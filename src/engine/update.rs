//! What the updater knows about this build, and which releases it looks for.
//!
//! The work itself is done by the `ship-shape` crate: it asks GitHub Releases for a newer build,
//! verifies its minisign signature, replaces the program and starts it again. The stable channel
//! compares version tags (`v1.2.3`), the dev channel the commit of the rolling release `latest`.

use serde::{Deserialize, Serialize};
use ship_shape::{InstallKind, UpdateChannel, UpdaterConfig};

/// Name of the release assets: `bambu-access.zip` (Windows) and `bambu-access.dmg` (macOS),
/// each with a `.minisig` signature beside it.
pub const ASSET_NAME: &str = "bambu-access";

/// Version of this build. For a stable build it comes from the tag.
pub const VERSION: &str = env!("BAMBU_ACCESS_VERSION");
/// Full commit hash of this build, empty if it was not built from a git checkout.
pub const COMMIT: &str = env!("BAMBU_ACCESS_COMMIT");
/// GitHub repository the releases come from, `owner/name`.
pub const REPO: &str = env!("BAMBU_ACCESS_REPO");
/// Public minisign key that release files must be signed with. Empty: no updates.
const PUBLIC_KEY: &str = env!("BAMBU_ACCESS_PUBKEY");
/// "stable" or "dev", set by the workflow that built the program.
const BUILT_FOR: &str = env!("BAMBU_ACCESS_CHANNEL");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channel {
    /// Released versions only.
    Stable,
    /// A new build after every change on the main branch.
    Dev,
}

impl Channel {
    /// The channel this build was made for, used until the user picks one.
    pub fn of_build() -> Self {
        if BUILT_FOR.eq_ignore_ascii_case("stable") { Self::Stable } else { Self::Dev }
    }

    fn ship_shape(self) -> UpdateChannel {
        match self {
            Self::Stable => UpdateChannel::Stable,
            Self::Dev => UpdateChannel::Dev,
        }
    }
}

/// Short form of the commit, as the dev channel lists it.
pub fn short_commit() -> &'static str {
    COMMIT.get(..7).unwrap_or(COMMIT)
}

/// "0.1.0 (stable)" or "0.1.0 (dev 1a2b3c4)", for the about box.
pub fn describe_build() -> String {
    match (Channel::of_build(), short_commit()) {
        (Channel::Stable, _) => format!("{VERSION} (stable)"),
        (Channel::Dev, "") => format!("{VERSION} (dev)"),
        (Channel::Dev, c) => format!("{VERSION} (dev {c})"),
    }
}

/// False for a build without a signing key: it could not trust anything it downloads.
pub fn available() -> bool {
    !PUBLIC_KEY.is_empty()
}

/// What ship-shape needs, or None if this build cannot update itself.
pub fn config(channel: Channel) -> Option<(UpdaterConfig, UpdateChannel)> {
    if !available() {
        return None;
    }
    let config = UpdaterConfig::new(REPO, ASSET_NAME, "Bambu Access", PUBLIC_KEY, VERSION)
        .with_commit(COMMIT)
        // there is no installer: the zip is unpacked over the program folder
        .with_install_kind(InstallKind::Portable)
        .with_user_agent(format!("bambu-access/{VERSION}"));
    // the settings folder of a test run must survive the restart
    #[cfg(target_os = "macos")]
    let config = match std::env::var_os("BAMBU_ACCESS_DATA") {
        Some(dir) => config.with_macos_relaunch_env("BAMBU_ACCESS_DATA", dir),
        None => config,
    };
    Some((config, channel.ship_shape()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_is_described_with_its_channel() {
        let text = describe_build();
        assert!(text.starts_with(VERSION), "{text}");
        assert!(text.contains("stable") || text.contains("dev"), "{text}");
    }

    #[test]
    fn short_commit_has_seven_characters_at_most() {
        assert!(short_commit().len() <= 7);
    }

    #[test]
    fn channel_is_saved_by_name() {
        assert_eq!(serde_json::to_string(&Channel::Dev).unwrap(), "\"Dev\"");
        assert_eq!(serde_json::from_str::<Channel>("\"Stable\"").unwrap(), Channel::Stable);
    }
}
