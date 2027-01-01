//! What the hooks of AI tools report: commands, and edits without a command.

use std::collections::HashSet;
use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::add::{AddError, add_with};
use crate::changes::{Changes, ChangesError, Key, rules_of};
use crate::config::{Config, TropsDir};
use crate::deletion;
use crate::files::full_path;
use crate::output::{self, OutputError};
use crate::record::{Command, SessionId};
use crate::removed::Removed;
use crate::requests;
use crate::session::{self, SessionError};
use crate::session_log;

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("cannot understand the call of the hook: {0}")]
    Broken(#[from] serde_json::Error),
    #[error("the call of the hook does not say in which directory the command runs")]
    NoDirectory,
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Changes(#[from] ChangesError),
    #[error(transparent)]
    Output(#[from] OutputError),
    #[error(transparent)]
    Add(#[from] AddError),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

/// The session of an AI, and the home directory of its user.
pub struct Work<'a> {
    pub dir: &'a TropsDir,
    pub session: &'a SessionId,
    pub home: Option<PathBuf>,
}

impl Work<'_> {
    fn changes(&self, key: Key) -> Changes<'_> {
        Changes {
            dir: self.dir,
            session: self.session,
            home: self.home.clone(),
            key,
        }
    }

    pub fn before_command(&self, key: Key, line: &str, cwd: &Path) -> Result<(), HookError> {
        Ok(self.changes(key).before(line, cwd)?)
    }

    /// Notes that the hook of the tool will also be called after the command.
    pub fn start_call(&self, key: Key, cwd: &Path) -> Result<(), HookError> {
        Ok(self.changes(key).keep_cwd(cwd)?)
    }

    pub fn is_in_call(&self, key: Key) -> Result<bool, HookError> {
        Ok(self.changes(key).cwd()?.is_some())
    }

    pub fn end_call(&self, key: Key) -> Result<(), HookError> {
        Ok(self.changes(key).clean_up()?)
    }

    /// Returns what the user should know.
    pub fn after_command(&self, key: Key, command: Command) -> Result<Option<String>, HookError> {
        let (line, cwd) = (command.command.clone(), PathBuf::from(&command.cwd));
        let (exit, ms) = (command.exit, command.ms);
        let actor = session::actor(self.dir, self.session)?;
        let id = session::record_command(self.dir, self.session.clone(), actor.clone(), command)?;
        let changes = self.changes(key);
        // This goes away when the changes are recorded.
        let called = changes.called_at();
        let files = changes.after(&line, &cwd, exit, &actor, &id);
        let started = ms.map(|ms| output::start(Duration::from_millis(ms), called));
        output::attach(self.dir, &actor, &id, &line, started)?;
        match files {
            // Not every hook can be called before a command.
            Ok(told) => Ok(told.about_busy_files()),
            Err(ChangesError::NoBefore) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// `cwd` is where the AI works, if its tool says it.
    pub fn before_edit(&self, file: &Path, cwd: Option<&Path>) -> Result<(), HookError> {
        let file = full(file);
        let place = self.changes(Key::file(&file));
        place.before_edit(&file)?;
        Ok(cwd.map_or(Ok(()), |cwd| place.keep_cwd(cwd))?)
    }

    pub fn after_edit(&self, file: &Path, cwd: Option<&Path>) -> Result<(), HookError> {
        let file = full(file);
        let actor = session::actor(self.dir, self.session)?;
        let is_removed = Removed::load(self.dir).map_err(ChangesError::from)?;
        if is_removed.contains(&file) {
            return Ok(self.changes(Key::file(&file)).clean_up()?);
        }
        let place = self.changes(Key::file(&file));
        // As for a command, the directory before the edit counts.
        let kept = place.cwd()?;
        let cwd = kept.as_deref().or(cwd);
        match place.after_edit(&file, cwd, &actor) {
            // Then the last recorded version has to do.
            Err(ChangesError::NoBefore) => {
                let rules = rules_of(self.dir, self.home.as_deref())?;
                let lock = self.dir.recording_lock();
                let _recording = deletion::recording(self.dir)
                    .map_err(|source| ChangesError::Io { path: lock, source })?;
                let removed = Removed::load(self.dir).map_err(ChangesError::from)?;
                if removed.contains(&file) {
                    return Ok(());
                }
                add_with(self.dir, self.session, &rules, cwd, &file)?;
                Ok(())
            }
            result => Ok(result?),
        }
    }
}

impl Work<'_> {
    /// An editor was started by a command, and reports each file that it saves.
    /// Files that the command names are left to the shell.
    pub fn is_left_to_the_shell(&self, file: &Path) -> Result<bool, HookError> {
        let file = full(file);
        Ok(self
            .changes(Key::file(&file))
            .is_named_by_a_command(&file)?)
    }
}

fn full(file: &Path) -> PathBuf {
    full_path(file).unwrap_or_else(|_| file.to_owned())
}

/// The trops session of whichever AI tool started this program, if its hooks
/// have started one. When AI tools are nested, returns the innermost session.
pub fn around_us(dir: &TropsDir) -> Result<Option<SessionId>, SessionError> {
    let mut candidates = Vec::new();
    if let Some(session) = ClaudeCode::around_us(dir)? {
        candidates.push(session);
    }
    if let Some(session) = Antigravity::around_us(dir)? {
        candidates.push(session);
    }
    Ok(innermost(dir, candidates))
}

/// Picks the innermost session among `candidates`. A session started inside
/// another candidate wins; if none is an ancestor of another, the one that
/// started most recently wins (breaking ties in favor of later candidates).
pub fn innermost(dir: &TropsDir, candidates: Vec<SessionId>) -> Option<SessionId> {
    let mut unique = Vec::new();
    for id in candidates {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    if unique.len() <= 1 {
        return unique.into_iter().next();
    }
    let inner: Vec<SessionId> = unique
        .iter()
        .filter(|id| {
            !unique
                .iter()
                .any(|other| other != *id && is_ancestor(dir, id, other))
        })
        .cloned()
        .collect();
    let pool = if inner.is_empty() { unique } else { inner };
    if pool.len() == 1 {
        return pool.into_iter().next();
    }
    pool.into_iter().max_by_key(|id| started_at(dir, id))
}

/// Whether `ancestor` appears in the parent or `started-from` chain of
/// `descendant`.
fn is_ancestor(dir: &TropsDir, ancestor: &SessionId, descendant: &SessionId) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![descendant.clone()];
    while let Some(current) = stack.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        let mut parents = session::started_from(dir, &current);
        if let Ok((_, session)) = session_log::first(&dir.live_log(&current))
            && let Some(parent) = session.parent
        {
            parents.push(parent);
        }
        for parent in parents {
            if &parent == ancestor {
                return true;
            }
            stack.push(parent);
        }
    }
    false
}

fn started_at(dir: &TropsDir, id: &SessionId) -> Option<Timestamp> {
    session_log::first(&dir.live_log(id))
        .ok()
        .map(|(record, _)| record.time)
}

/// Whether `TROPS_NOT_FROM` excludes this tool session ID. Multiple IDs are
/// separated by commas when a human shell was started inside nested AI tools.
fn is_excluded(tool_session: &str) -> bool {
    env::var("TROPS_NOT_FROM").ok().is_some_and(|list| {
        list.split(',')
            .any(|item| !item.is_empty() && item == tool_session)
    })
}

/// What Claude Code tells a hook. Only the parts that are needed.
#[derive(Debug, Deserialize)]
pub struct ClaudeCode {
    session_id: String,
    cwd: Option<PathBuf>,
    #[serde(rename = "hook_event_name")]
    event: String,
    /// How a session started.
    #[serde(default)]
    source: String,
    #[serde(default)]
    tool_name: String,
    #[serde(default)]
    tool_input: Input,
    #[serde(default)]
    tool_use_id: String,
    #[serde(default)]
    tool_response: serde_json::Value,
    #[serde(default)]
    error: String,
    #[serde(default)]
    is_interrupt: bool,
    duration_ms: Option<u64>,
    /// What was sent to the AI. Any value, so that an error never quotes it.
    #[serde(default)]
    prompt: serde_json::Value,
    /// Only in a subagent.
    #[serde(default)]
    agent_id: serde_json::Value,
}

#[derive(Debug, Default, Deserialize)]
struct Input {
    command: Option<String>,
    file_path: Option<PathBuf>,
    notebook_path: Option<PathBuf>,
}

impl ClaudeCode {
    pub const TOOL: &str = "claude-code";

    /// The trops session of the Claude Code that started this program, if its
    /// hooks have started one.
    ///
    /// The hook at its start sets `TROPS_SESSION` for the commands of the AI.
    /// But if the plugin is enabled later, that hook has not run.
    pub fn around_us(dir: &TropsDir) -> Result<Option<SessionId>, SessionError> {
        let id = |name| env::var(name).ok().filter(|id| !id.is_empty());
        let Some(tool_session) = id("CLAUDE_CODE_SESSION_ID") else {
            return Ok(None);
        };
        // A person works here, for example in tmux that the AI has started. It
        // is set by `trops on` in a shell.
        if is_excluded(&tool_session) {
            return Ok(None);
        }
        session::find_of_tool(dir, Self::TOOL, &tool_session)
    }

    pub fn read(json: &[u8]) -> Result<Self, HookError> {
        Ok(serde_json::from_slice(json)?)
    }

    pub fn is_start(&self) -> bool {
        self.event == "SessionStart"
    }

    /// `false` if the same conversation goes on, for example after `/compact`.
    pub fn is_new_start(&self) -> bool {
        self.is_start() && !matches!(&*self.source, "compact" | "clear")
    }

    pub fn is_request(&self) -> bool {
        self.event == "UserPromptSubmit"
    }

    /// Marks where a request begins. Its text is only kept, or used for anything
    /// at all, if the settings say so.
    pub fn record_request(
        &self,
        dir: &TropsDir,
        parent: Option<&SessionId>,
    ) -> Result<(), HookError> {
        let prompt = self.prompt.as_str().unwrap_or_default();
        if !self.agent_id.is_null() || !requests::is_from_a_person(prompt) {
            return Ok(());
        }
        let session = self.session(dir, parent)?;
        let config = Config::read(&dir.config());
        let is_kept = config.is_ok_and(|config| config.requests.first_line);
        let text = is_kept.then(|| requests::first_line(prompt)).flatten();
        session::request(dir, session, text)?;
        Ok(())
    }

    /// After it, nothing else will tell the user about a problem.
    pub fn is_before(&self) -> bool {
        self.event == "PreToolUse"
    }

    /// The trops session for this session of the tool.
    pub fn session(
        &self,
        dir: &TropsDir,
        parent: Option<&SessionId>,
    ) -> Result<SessionId, HookError> {
        let id = session::of_tool(dir, None, Self::TOOL, &self.session_id, parent)?;
        Ok(id)
    }

    /// Returns what the user should know.
    pub fn record(&self, work: &Work) -> Result<Option<String>, HookError> {
        if let ("Bash", Some(line)) = (&*self.tool_name, &self.tool_input.command) {
            return self.command(work, line);
        }
        let input = &self.tool_input;
        let Some(file) = input.file_path.as_ref().or(input.notebook_path.as_ref()) else {
            return Ok(None);
        };
        let cwd = self.cwd();
        let file = cwd.map_or_else(|| file.clone(), |cwd| cwd.join(file));
        match &*self.event {
            "PreToolUse" => work.before_edit(&file, cwd)?,
            // An edit that failed usually changed nothing, and then nothing is
            // recorded.
            "PostToolUse" | "PostToolUseFailure" => work.after_edit(&file, cwd)?,
            _ => {}
        }
        Ok(None)
    }

    /// The directory that the tool passes. An empty one says nothing.
    fn cwd(&self) -> Option<&Path> {
        let cwd = self.cwd.as_deref();
        cwd.filter(|cwd| !cwd.as_os_str().is_empty())
    }

    fn command(&self, work: &Work, line: &str) -> Result<Option<String>, HookError> {
        let cwd = self.cwd().ok_or(HookError::NoDirectory)?;
        let key = Key::call(&self.tool_use_id);
        let place = work.changes(key.clone());
        match &*self.event {
            "PreToolUse" => {
                work.before_command(key, line, cwd)?;
                place.keep_cwd(cwd)?;
                Ok(None)
            }
            "PostToolUse" | "PostToolUseFailure" => {
                // What the tool says now is the directory after the command,
                // which may have been `cd`.
                let cwd = place.cwd()?.unwrap_or_else(|| cwd.to_owned());
                let command = Command {
                    cwd: cwd.to_string_lossy().into_owned(),
                    command: line.to_owned(),
                    exit: self.exit(),
                    ms: self.duration_ms.filter(|_| !self.is_in_background()),
                };
                let result = work.after_command(key, command);
                place.clean_up()?;
                result
            }
            _ => Ok(None),
        }
    }

    /// As in a shell, a command in the background counts as started, and its
    /// exit code is not known yet.
    fn is_in_background(&self) -> bool {
        self.tool_response.get("backgroundTaskId").is_some()
    }

    fn exit(&self) -> i32 {
        if self.event == "PostToolUse" {
            // Such as `grep` without a match. The tool does not treat it as a
            // failure, but the exit code was 1.
            let explained = self.tool_response.get("returnCodeInterpretation");
            return explained.is_some_and(|text| text.is_string()).into();
        }
        let code = self.error.lines().next().unwrap_or_default();
        match code.strip_prefix("Exit code ").map(str::parse) {
            Some(Ok(code)) => code,
            // As a shell says it after Ctrl-C.
            _ if self.is_interrupt => 130,
            _ => 1,
        }
    }
}

/// What Antigravity tells a hook. Only the parts that are needed.
#[derive(Debug, Deserialize)]
pub struct Antigravity {
    #[serde(rename = "conversationId")]
    conversation_id: String,
    #[serde(default, rename = "rootConversationId")]
    root_conversation_id: String,
    #[serde(default)]
    cwd: Option<PathBuf>,
    #[serde(default, rename = "workspacePaths")]
    workspace_paths: Vec<PathBuf>,
    #[serde(rename = "hookEventName")]
    event: String,
    #[serde(default, rename = "toolCall")]
    tool_call: Option<AntigravityToolCall>,
    #[serde(default)]
    result: String,
    #[serde(default)]
    error: String,
    #[serde(default, rename = "invocationNum")]
    invocation_num: Option<u64>,
    /// What was sent to the AI. Any value, so that an error never quotes it.
    #[serde(default, rename = "lastUserInput")]
    last_user_input: serde_json::Value,
}

#[derive(Debug, Default, Deserialize)]
struct AntigravityToolCall {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    args: AntigravityArgs,
}

#[derive(Debug, Default, Deserialize)]
struct AntigravityArgs {
    #[serde(rename = "CommandLine")]
    command_line: Option<String>,
    #[serde(rename = "Path")]
    path: Option<PathBuf>,
    #[serde(default, rename = "IsDaemon")]
    is_daemon: bool,
}

impl Antigravity {
    pub const TOOL: &str = "antigravity";

    /// The trops session of the Antigravity conversation that started this
    /// program, if its hooks have started one.
    pub fn around_us(dir: &TropsDir) -> Result<Option<SessionId>, SessionError> {
        let id = |name| env::var(name).ok().filter(|id| !id.is_empty());
        let Some(conversation) = id("ANTIGRAVITY_CONVERSATION_ID") else {
            return Ok(None);
        };
        let root = id("ANTIGRAVITY_SOURCE_METADATA")
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|json| {
                json.get("rootConversationId")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            });
        let tool_session = root.as_deref().unwrap_or(&conversation);
        // A person works here, for example in tmux that the AI has started. It
        // is set by `trops on` in a shell.
        if is_excluded(&conversation) || is_excluded(tool_session) {
            return Ok(None);
        }
        session::find_of_tool(dir, Self::TOOL, tool_session)
    }

    pub fn read(json: &[u8]) -> Result<Self, HookError> {
        Ok(serde_json::from_slice(json)?)
    }

    pub fn is_start(&self) -> bool {
        self.event == "SessionStart"
    }

    pub fn is_request(&self) -> bool {
        self.event == "PreInvocation"
    }

    /// After it, nothing else will tell the user about a problem.
    pub fn is_before(&self) -> bool {
        self.event == "PreToolUse"
    }

    fn tool_session_id(&self) -> &str {
        if self.root_conversation_id.is_empty() {
            &self.conversation_id
        } else {
            &self.root_conversation_id
        }
    }

    fn is_subagent(&self) -> bool {
        !self.root_conversation_id.is_empty() && self.root_conversation_id != self.conversation_id
    }

    /// Marks where a request begins. `PreInvocation` runs before every model
    /// call in a turn, so only the first invocation of a turn or a changed
    /// prompt is recorded.
    pub fn record_request(
        &self,
        dir: &TropsDir,
        parent: Option<&SessionId>,
    ) -> Result<(), HookError> {
        let prompt = self.last_user_input.as_str().unwrap_or_default();
        if self.is_subagent() || prompt.trim().is_empty() || !requests::is_from_a_person(prompt) {
            return Ok(());
        }
        let session = self.session(dir, parent)?;
        let state = dir.last_request(&session);
        let (salt, previous) = read_request_state(&state);
        let digest = salted_hash(&salt, prompt.as_bytes());
        let is_new = self.invocation_num == Some(0) || previous.as_deref() != Some(digest.as_str());
        if !is_new {
            return Ok(());
        }
        let _ = write_request_state(&state, &salt, &digest);
        let config = Config::read(&dir.config());
        let is_kept = config.is_ok_and(|config| config.requests.first_line);
        let text = is_kept.then(|| requests::first_line(prompt)).flatten();
        session::request(dir, session, text)?;
        Ok(())
    }

    /// The trops session for this conversation of the tool.
    pub fn session(
        &self,
        dir: &TropsDir,
        parent: Option<&SessionId>,
    ) -> Result<SessionId, HookError> {
        let id = session::of_tool(dir, None, Self::TOOL, self.tool_session_id(), parent)?;
        Ok(id)
    }

    /// Returns what the user should know.
    pub fn record(&self, work: &Work) -> Result<Option<String>, HookError> {
        let Some(call) = &self.tool_call else {
            return Ok(None);
        };
        if let ("run_command", Some(line)) = (&*call.name, &call.args.command_line) {
            return self.command(work, &call.id, line, call.args.is_daemon);
        }
        if !matches!(&*call.name, "write_file" | "edit_file") {
            return Ok(None);
        }
        let Some(file) = call.args.path.as_ref() else {
            return Ok(None);
        };
        let cwd = self.cwd();
        let file = cwd.map_or_else(|| file.clone(), |cwd| cwd.join(file));
        match &*self.event {
            "PreToolUse" => work.before_edit(&file, cwd)?,
            "PostToolUse" => work.after_edit(&file, cwd)?,
            _ => {}
        }
        Ok(None)
    }

    /// The directory that the tool passes, falling back to its first workspace.
    fn cwd(&self) -> Option<&Path> {
        self.cwd
            .as_deref()
            .filter(|cwd| !cwd.as_os_str().is_empty())
            .or_else(|| {
                self.workspace_paths
                    .iter()
                    .map(PathBuf::as_path)
                    .find(|path| !path.as_os_str().is_empty())
            })
    }

    fn command(
        &self,
        work: &Work,
        call_id: &str,
        line: &str,
        is_daemon: bool,
    ) -> Result<Option<String>, HookError> {
        let cwd = self.cwd().ok_or(HookError::NoDirectory)?;
        let key = Key::call(call_id);
        let place = work.changes(key.clone());
        match &*self.event {
            "PreToolUse" => {
                work.before_command(key, line, cwd)?;
                place.keep_cwd(cwd)?;
                Ok(None)
            }
            "PostToolUse" => {
                let cwd = place.cwd()?.unwrap_or_else(|| cwd.to_owned());
                let command = Command {
                    cwd: cwd.to_string_lossy().into_owned(),
                    command: line.to_owned(),
                    exit: self.exit(is_daemon),
                    ms: None,
                };
                let result = work.after_command(key, command);
                place.clean_up()?;
                result
            }
            _ => Ok(None),
        }
    }

    fn exit(&self, is_daemon: bool) -> i32 {
        if !self.error.is_empty() {
            let first = self.error.lines().next().unwrap_or_default();
            return parse_exit_line(first)
                .unwrap_or_else(|| if is_interrupted(&self.error) { 130 } else { 1 });
        }
        if is_daemon || is_background_result(&self.result) {
            return 0;
        }
        if let Some(first) = self.result.lines().next()
            && let Some(code) = parse_exit_line(first)
        {
            return code;
        }
        // Antigravity has no dedicated exit code field and reports command
        // failures in `result` with an empty `error`. When the exit code cannot
        // be read, record a failure so failures are not silently missed.
        if is_interrupted(&self.result) { 130 } else { 1 }
    }
}

fn parse_exit_line(line: &str) -> Option<i32> {
    let lower = line.trim().to_ascii_lowercase();
    for prefix in ["command exited with code ", "exit status ", "exit code "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let token = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_end_matches('.');
            if let Ok(code) = token.parse::<i32>() {
                return Some(code);
            }
        }
    }
    None
}

fn is_background_result(result: &str) -> bool {
    let first = result.lines().next().unwrap_or_default();
    first.starts_with("Tool is running as a background task")
        || first.starts_with("Command is running in the background")
        || first.starts_with("Command is still running")
}

fn is_interrupted(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("interrupt") || lower.contains("cancel")
}

/// How long an Antigravity hook notice stays visible in `trops status`.
const NOTICE_REMEMBERED_FOR: SignedDuration = SignedDuration::from_hours(7 * 24);

/// The last error or message from an Antigravity hook that ran on an event
/// (such as `PostToolUse`) which cannot show a message to the user directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityNotice {
    pub message: String,
    pub time: Timestamp,
    #[serde(default)]
    pub shown: bool,
}

impl AntigravityNotice {
    pub fn save(dir: &TropsDir, message: String) -> io::Result<()> {
        let notice = Self {
            message,
            time: Timestamp::now(),
            shown: false,
        };
        notice.write(dir)
    }

    pub fn load(dir: &TropsDir) -> Option<Self> {
        let notice: Self =
            serde_json::from_slice(&fs::read(dir.antigravity_notice()).ok()?).ok()?;
        (Timestamp::now().duration_since(notice.time) < NOTICE_REMEMBERED_FOR).then_some(notice)
    }

    /// Returns the message once for the next hook event that can show it to the
    /// user, marking it as shown while keeping it for `trops status`.
    pub fn take_unshown(dir: &TropsDir) -> Option<String> {
        let mut notice = Self::load(dir)?;
        if notice.shown {
            return None;
        }
        notice.shown = true;
        let _ = notice.write(dir);
        Some(notice.message)
    }

    /// Removes a notice that was already shown once a new session starts.
    pub fn clear_if_shown(dir: &TropsDir) {
        if Self::load(dir).is_some_and(|notice| notice.shown) {
            let _ = fs::remove_file(dir.antigravity_notice());
        }
    }

    fn write(&self, dir: &TropsDir) -> io::Result<()> {
        let path = dir.antigravity_notice();
        let parent = path.parent().expect("it is in the trops directory");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let new = path.with_extension(format!("{}.new", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        fs::rename(new, path)
    }
}

/// Reads the per-session random salt and last salted prompt digest, or makes a
/// new random salt if none was saved yet.
fn read_request_state(path: &Path) -> ([u8; 16], Option<String>) {
    if let Ok(text) = fs::read_to_string(path) {
        let mut lines = text.lines();
        if let (Some(salt_hex), Some(digest)) = (lines.next(), lines.next())
            && let Some(salt) = parse_salt(salt_hex)
            && !digest.is_empty()
        {
            return (salt, Some(digest.to_owned()));
        }
    }
    let mut salt = [0u8; 16];
    let _ = getrandom::fill(&mut salt);
    (salt, None)
}

fn write_request_state(path: &Path, salt: &[u8; 16], digest: &str) -> io::Result<()> {
    let parent = path.parent().expect("it is in the trops directory");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let new = path.with_extension(format!("{}.new", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    let content = format!("{}\n{digest}\n", hex(salt));
    file.write_all(content.as_bytes())?;
    fs::rename(new, path)
}

fn salted_hash(salt: &[u8; 16], prompt: &[u8]) -> String {
    let mut sha1 = Sha1::new();
    sha1.update(salt);
    sha1.update([0]);
    sha1.update(prompt);
    hex(&sha1.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn parse_salt(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 {
        return None;
    }
    let mut salt = [0u8; 16];
    for (index, byte) in salt.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(salt)
}
