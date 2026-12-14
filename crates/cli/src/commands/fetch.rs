//! Fetch subcommand execution.

use crate::cli::FetchArgs;
use crate::style::Styler;

/// Download objects and remote-tracking refs from a remote.
#[allow(
    clippy::unused_async,
    reason = "the fetch flow will await remote I/O once implemented"
)]
pub async fn run(_store: &str, _args: &FetchArgs, _style: Styler) -> anyhow::Result<()> {
    // TODO: fetch the remote's objects, verify and store them, and move
    // the `refs/remotes/<remote>/` refs; local refs and the world stay
    // untouched.
    Ok(())
}
