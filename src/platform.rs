//! Host platform names, as used by `--os`, `--arch` and the `available` definition fields.

pub fn host_os() -> String {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
    .to_owned()
}

pub fn host_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
    .to_owned()
}
