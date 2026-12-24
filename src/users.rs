//! Names of users and groups. The system is asked, because they can also come
//! from a directory service.

use nix::unistd::{Gid, Group, Uid, User};

/// The number, if the user has no name.
pub fn user_name(id: u32) -> String {
    match User::from_uid(Uid::from_raw(id)) {
        Ok(Some(user)) => user.name,
        _ => id.to_string(),
    }
}

/// The number, if the group has no name.
pub fn group_name(id: u32) -> String {
    match Group::from_gid(Gid::from_raw(id)) {
        Ok(Some(group)) => group.name,
        _ => id.to_string(),
    }
}

/// The ID of the user who runs this program.
pub fn current_id() -> u32 {
    Uid::effective().as_raw()
}
