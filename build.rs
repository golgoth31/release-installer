fn main() {
    println!("cargo:rerun-if-env-changed=RI_VERSION");
    println!("cargo:rerun-if-env-changed=RI_BUILD_DATE");
    println!("cargo:rerun-if-env-changed=RI_BUILT_BY");

    let version = std::env::var("RI_VERSION").unwrap_or_else(|_| "dev".to_owned());
    let date = std::env::var("RI_BUILD_DATE").unwrap_or_else(|_| "unknown".to_owned());
    let built_by = std::env::var("RI_BUILT_BY").unwrap_or_else(|_| "cargo".to_owned());
    println!("cargo:rustc-env=RI_VERSION={version}");
    println!("cargo:rustc-env=RI_BUILD_DATE={date}");
    println!("cargo:rustc-env=RI_BUILT_BY={built_by}");
}
