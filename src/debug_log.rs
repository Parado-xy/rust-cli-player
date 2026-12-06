//! Opt-in file debug logging (`MUSICBOX_DEBUG_LOG=/path/to/log`).

use std::{
    fs::OpenOptions,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

/// Append one timestamped line to `MUSICBOX_DEBUG_LOG` when set; no-op otherwise.
pub fn log(event: &str) {
    let Some(path) = std::env::var_os("MUSICBOX_DEBUG_LOG").filter(|p| !p.is_empty()) else {
        return;
    };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let _ = writeln!(file, "[{ts_ms}] {event}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_is_noop_when_env_unset() {
        log("noop_check");
    }
}
