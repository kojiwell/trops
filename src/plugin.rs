//! Compares the plugin for an AI tool with this program. Each one is updated on
//! its own, so one of them can be too old for the other.

use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::config::TropsDir;

/// The oldest Claude Code plugin that fits this program. Raise it when an older
/// plugin would not record correctly, or would give advice that is no longer
/// right.
pub const OLDEST_PLUGIN: &str = "0.1.0";

/// The oldest Antigravity plugin that fits this program.
pub const OLDEST_ANTIGRAVITY_PLUGIN: &str = "0.1.0";

/// How the README updates the Claude Code plugin.
pub const UPDATE_PLUGIN: [&str; 2] = [
    "claude plugin marketplace update trops",
    "claude plugin update trops@trops",
];

/// How the README updates the Antigravity plugin.
pub const UPDATE_ANTIGRAVITY_PLUGIN: &str =
    "agy plugin install https://github.com/kojiwell/trops/tree/main/integrations/antigravity";

/// How to update this program.
pub const UPDATE_TROPS: &str = "https://github.com/kojiwell/trops#updating";

/// Who removes the plugin, or stops using the tool, is not warned for longer.
const REMEMBERED_FOR: SignedDuration = SignedDuration::from_hours(7 * 24);

/// Which AI tool a saved plugin state belongs to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginTool {
    #[default]
    ClaudeCode,
    Antigravity,
}

impl PluginTool {
    fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
        }
    }

    fn oldest(self) -> &'static str {
        match self {
            Self::ClaudeCode => OLDEST_PLUGIN,
            Self::Antigravity => OLDEST_ANTIGRAVITY_PLUGIN,
        }
    }

    fn path(self, dir: &TropsDir) -> PathBuf {
        match self {
            Self::ClaudeCode => dir.plugin(),
            Self::Antigravity => dir.antigravity_plugin(),
        }
    }
}

/// What the plugin said about itself when a session of the AI tool started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    #[serde(default)]
    tool: PluginTool,
    /// Missing in a plugin from before it had a version.
    version: Option<String>,
    /// The oldest trops that fits the plugin.
    needs: Option<String>,
    time: Timestamp,
}

impl Plugin {
    /// The Claude Code plugin whose hook has called this program. `None` for a
    /// hook that someone has set up without the plugin.
    ///
    /// These are variables and not options, because an earlier trops would
    /// refuse an option that it does not know, and record nothing.
    pub fn from_env() -> Option<Self> {
        Self::from_env_for(PluginTool::ClaudeCode, "CLAUDE_PLUGIN_ROOT")
    }

    /// The Antigravity plugin whose hook has called this program.
    pub fn from_env_antigravity() -> Option<Self> {
        Self::from_env_for(PluginTool::Antigravity, "PLUGIN_ROOT")
    }

    fn from_env_for(tool: PluginTool, root_var: &str) -> Option<Self> {
        let given = |name| env::var(name).ok().filter(|value| !value.is_empty());
        let version = given("TROPS_PLUGIN_VERSION");
        if version.is_none() && given(root_var).is_none() {
            return None;
        }
        Some(Self {
            tool,
            version,
            needs: given("TROPS_PLUGIN_NEEDS"),
            time: Timestamp::now(),
        })
    }

    /// Keeps it for `trops status`.
    pub fn save(&self, dir: &TropsDir) -> io::Result<()> {
        let path = self.tool.path(dir);
        let new = path.with_extension(format!("{}.new", std::process::id()));
        fs::create_dir_all(path.parent().expect("it is in the trops directory"))?;
        fs::write(&new, serde_json::to_vec(self)?)?;
        fs::rename(new, path)
    }

    /// The Claude Code plugin of the last session, unless that was long ago.
    pub fn load(dir: &TropsDir) -> Option<Self> {
        Self::load_for(dir, PluginTool::ClaudeCode)
    }

    /// The Antigravity plugin of the last session, unless that was long ago.
    pub fn load_antigravity(dir: &TropsDir) -> Option<Self> {
        Self::load_for(dir, PluginTool::Antigravity)
    }

    fn load_for(dir: &TropsDir, tool: PluginTool) -> Option<Self> {
        // It is only used for a warning, so a problem with it is not worth more.
        let mut plugin: Self = serde_json::from_slice(&fs::read(tool.path(dir)).ok()?).ok()?;
        plugin.tool = tool;
        (Timestamp::now().duration_since(plugin.time) < REMEMBERED_FOR).then_some(plugin)
    }

    /// Which of the two is too old, and how to update it.
    pub fn problem(&self) -> Option<String> {
        self.problem_with(env!("CARGO_PKG_VERSION"), self.tool.oldest())
    }

    fn problem_with(&self, trops: &str, oldest: &str) -> Option<String> {
        let label = self.tool.label();
        if let Some(needs) = self.needs.as_deref().filter(|needs| is_older(trops, needs)) {
            return Some(format!(
                "this trops ({trops}) is older than its plugin for {label} needs ({needs} or later). To update trops, see {UPDATE_TROPS}"
            ));
        }
        let version = self.version.as_deref();
        if version.is_some_and(|version| !is_older(version, oldest)) {
            return None;
        }
        let version = version.unwrap_or("without a version");
        match self.tool {
            PluginTool::ClaudeCode => {
                let [first, second] = UPDATE_PLUGIN;
                Some(format!(
                    "the plugin for {label} ({version}) is older than this trops needs ({oldest} or later). To update it, run these two lines, and then start {label} again:\n  {first}\n  {second}"
                ))
            }
            PluginTool::Antigravity => Some(format!(
                "the plugin for {label} ({version}) is older than this trops needs ({oldest} or later). To update it, run this line, and then start {label} again:\n  {UPDATE_ANTIGRAVITY_PLUGIN}"
            )),
        }
    }
}

/// What is not a version counts as old. An oldest one always is a version.
fn is_older(version: &str, oldest: &str) -> bool {
    let Ok(oldest) = Version::parse(oldest) else {
        return false;
    };
    Version::parse(version).map_or(true, |version| version < oldest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(tool: PluginTool, version: Option<&str>, needs: Option<&str>) -> Plugin {
        Plugin {
            tool,
            version: version.map(str::to_owned),
            needs: needs.map(str::to_owned),
            time: Timestamp::now(),
        }
    }

    #[test]
    fn finds_the_one_that_is_too_old() {
        let trops = "1.0.0-alpha.10";
        let problem = |version, needs| {
            plugin(PluginTool::ClaudeCode, version, needs).problem_with(trops, "0.10.0")
        };
        for (version, needs) in [
            ("0.10.0", None),
            ("0.11.0", Some("1.0.0-alpha.9")),
            ("1.0.0", Some("1.0.0-alpha.10")),
            // A mistake in the plugin is not the fault of the user.
            ("0.10.0", Some("new")),
        ] {
            assert_eq!(problem(Some(version), needs), None, "{version} {needs:?}");
        }
        for version in [None, Some("0.9.0"), Some("0.10.0-beta"), Some("f6a02ba")] {
            let text = problem(version, Some("1.0.0-alpha.9")).unwrap();
            assert!(text.contains(UPDATE_PLUGIN[1]), "{text}");
        }
        for needs in ["1.0.0-alpha.11", "1.0.0-beta.1", "1.0.0", "1.0.1"] {
            let text = problem(Some("0.11.0"), Some(needs)).unwrap();
            assert!(text.contains(UPDATE_TROPS), "{text}");
        }
        let agy = plugin(
            PluginTool::Antigravity,
            Some("0.1.0"),
            Some("1.0.0-alpha.9"),
        )
        .problem_with(trops, "0.2.0")
        .unwrap();
        assert!(agy.contains(UPDATE_ANTIGRAVITY_PLUGIN), "{agy}");
    }

    #[test]
    fn forgets_the_last_session_after_some_days() {
        let home = tempfile::TempDir::new().unwrap();
        let dir = TropsDir::from_env(Some(home.path().into()), None).unwrap();
        assert_eq!(Plugin::load(&dir), None);
        for (hours, is_kept) in [(6 * 24, true), (8 * 24, false)] {
            let mut plugin = plugin(PluginTool::ClaudeCode, None, None);
            plugin.time -= SignedDuration::from_hours(hours);
            plugin.save(&dir).unwrap();
            assert_eq!(Plugin::load(&dir), is_kept.then_some(plugin));
        }
    }
}
