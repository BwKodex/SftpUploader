//! The machine ID binding the Secret Store to one machine, read directly
//! (no subprocess): `/etc/machine-id` then `/var/lib/dbus/machine-id`
//! (Linux), IOKit's `IOPlatformUUID` (macOS), the registry `MachineGuid`
//! (Windows). A machine without a stable ID cannot use the store.

/// The machine ID, or why there is none.
pub(crate) fn machine_id() -> Result<String, String> {
    let id = read()?;
    let id = id.trim();
    if id.is_empty() {
        Err("the machine ID is empty".into())
    } else {
        Ok(id.to_string())
    }
}

#[cfg(target_os = "linux")]
fn read() -> Result<String, String> {
    const PATHS: [&str; 2] = ["/etc/machine-id", "/var/lib/dbus/machine-id"];
    PATHS
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find(|id| !id.trim().is_empty())
        .ok_or_else(|| format!("neither {} nor {} holds a machine ID", PATHS[0], PATHS[1]))
}

#[cfg(any(target_os = "macos", windows))]
fn read() -> Result<String, String> {
    machine_uid::get().map_err(|e| format!("cannot read the machine ID: {e}"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read() -> Result<String, String> {
    Err("no machine ID reader for this platform".into())
}
