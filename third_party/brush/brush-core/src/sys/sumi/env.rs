//! Environment variable retrieval for Sumi.

/// Retrieves the environment the shell was started with (its start-up message's). A variable
/// whose name or value is not UTF-8 is left out rather than ending the shell.
pub(crate) fn get_host_env_vars() -> impl Iterator<Item = (String, String)> {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
}
