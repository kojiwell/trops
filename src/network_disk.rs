//! Finds out whether other hosts can use a directory too.

use std::path::Path;

/// Whether this directory is on NFS or another disk that is reached through the
/// network. If this is not known, the answer is no.
#[cfg(target_os = "linux")]
pub fn has(path: &Path) -> bool {
    /// See `man 2 statfs`. The names of some are not in the library.
    const NETWORK: [u32; 11] = [
        0x6969,      // NFS
        0x517b,      // SMB
        0xfe53_4d42, // SMB 2
        0xff53_4d42, // CIFS
        0x5346_414f, // AFS
        0x00c3_6400, // Ceph
        0x0bd0_0bd3, // Lustre
        0x4750_4653, // GPFS
        0x1983_0326, // BeeGFS
        0x0102_1997, // 9P
        0x6573_5546, // FUSE, which SSHFS and GlusterFS use
    ];
    nix::sys::statfs::statfs(path)
        .is_ok_and(|disk| NETWORK.contains(&(disk.filesystem_type().0 as u32)))
}

#[cfg(target_os = "macos")]
pub fn has(path: &Path) -> bool {
    use nix::mount::MntFlags;

    nix::sys::statfs::statfs(path).is_ok_and(|disk| !disk.flags().contains(MntFlags::MNT_LOCAL))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_of_this_computer_is_not_on_the_network() {
        assert!(!has(Path::new("/")));
        assert!(!has(Path::new("/does/not/exist")));
    }
}
