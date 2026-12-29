pub struct BuildInfo {
    pub version: &'static str,
    pub date: &'static str,
    pub built_by: &'static str,
}

pub const BUILD: BuildInfo = BuildInfo {
    version: env!("RI_VERSION"),
    date: env!("RI_BUILD_DATE"),
    built_by: env!("RI_BUILT_BY"),
};
