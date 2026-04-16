use std::path::PathBuf;

use cdx_wrapper::ShellKind;

#[derive(Clone, Debug, Default)]
pub(super) struct InstallArgs {
    pub(super) shell: Option<String>,
    pub(super) bin_dir: Option<PathBuf>,
    pub(super) profile: Option<PathBuf>,
    pub(super) no_profile: bool,
}

#[derive(Clone, Debug)]
pub(super) struct InstallTarget {
    pub(super) shell: ShellKind,
    pub(super) bin_dir: PathBuf,
    pub(super) profile: Option<PathBuf>,
}

#[derive(Clone, Copy)]
pub(super) enum FrontdoorBinary {
    CodexAccount,
    CodexAuth,
}

pub(super) struct SimpleFrontdoorShim {
    pub(super) name: &'static str,
    pub(super) binary: FrontdoorBinary,
    pub(super) pre_args: &'static [&'static str],
}

pub(super) const SIMPLE_FRONTDOOR_SHIMS: &[SimpleFrontdoorShim] = &[
    SimpleFrontdoorShim {
        name: "cdxaccount",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxauthbin",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxstatus",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["status"],
    },
    SimpleFrontdoorShim {
        name: "cdxquota",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["quota"],
    },
    SimpleFrontdoorShim {
        name: "cdxauth",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxmirror",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["mirror-base"],
    },
    SimpleFrontdoorShim {
        name: "cdxhot",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["hot"],
    },
    SimpleFrontdoorShim {
        name: "cdxowner",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["owner"],
    },
    SimpleFrontdoorShim {
        name: "cdxbootstrap",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["bootstrap-import"],
    },
    SimpleFrontdoorShim {
        name: "cdxq",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["quota"],
    },
    SimpleFrontdoorShim {
        name: "cdxusage",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage"],
    },
    SimpleFrontdoorShim {
        name: "cdxu",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage"],
    },
    SimpleFrontdoorShim {
        name: "cdxlive",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage", "--live"],
    },
    SimpleFrontdoorShim {
        name: "aiusage",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage"],
    },
    SimpleFrontdoorShim {
        name: "aiu",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage", "--live"],
    },
    SimpleFrontdoorShim {
        name: "cdxlogin",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["login"],
    },
    SimpleFrontdoorShim {
        name: "cdxshell",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["shell"],
    },
    SimpleFrontdoorShim {
        name: "cdxsessions",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["sessions"],
    },
    SimpleFrontdoorShim {
        name: "cdxdoctor",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["doctor"],
    },
    SimpleFrontdoorShim {
        name: "cdxactive",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["active"],
    },
    SimpleFrontdoorShim {
        name: "cdxuse",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["use"],
    },
    SimpleFrontdoorShim {
        name: "cdxtouched",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["touched"],
    },
    SimpleFrontdoorShim {
        name: "cdxaudit",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["audit"],
    },
    SimpleFrontdoorShim {
        name: "cdxpanel",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["panel"],
    },
    SimpleFrontdoorShim {
        name: "cdxfav",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["favorite"],
    },
    SimpleFrontdoorShim {
        name: "cdxclone",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["clone"],
    },
    SimpleFrontdoorShim {
        name: "cdxexport",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["export"],
    },
    SimpleFrontdoorShim {
        name: "cdximport",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["import"],
    },
    SimpleFrontdoorShim {
        name: "cdxremove",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["remove"],
    },
    SimpleFrontdoorShim {
        name: "cdxlast",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["last"],
    },
];

pub(super) fn simple_frontdoor_shim(name: &str) -> Option<&'static SimpleFrontdoorShim> {
    SIMPLE_FRONTDOOR_SHIMS.iter().find(|shim| shim.name == name)
}

pub(super) fn frontdoor_binary_env_var(binary: FrontdoorBinary) -> &'static str {
    match binary {
        FrontdoorBinary::CodexAccount => "CODEX_ACCOUNT_BIN",
        FrontdoorBinary::CodexAuth => "CODEX_AUTH_BIN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shim_name_is_unique() {
        let mut names: Vec<&str> = SIMPLE_FRONTDOOR_SHIMS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "duplicate shim name");
    }

    #[test]
    fn simple_frontdoor_shim_lookup_roundtrips() {
        for shim in SIMPLE_FRONTDOOR_SHIMS {
            let found = simple_frontdoor_shim(shim.name).expect("lookup by name");
            assert_eq!(found.name, shim.name);
        }
        assert!(simple_frontdoor_shim("does-not-exist").is_none());
    }

    #[test]
    fn frontdoor_binary_env_var_covers_variants() {
        assert_eq!(
            frontdoor_binary_env_var(FrontdoorBinary::CodexAccount),
            "CODEX_ACCOUNT_BIN"
        );
        assert_eq!(
            frontdoor_binary_env_var(FrontdoorBinary::CodexAuth),
            "CODEX_AUTH_BIN"
        );
    }
}
