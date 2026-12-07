//! The `DISTRO_VERSION` line of the OS distro configuration
//! (`os/meta-tinything/conf/distro/tinything.conf`). It becomes the OS's
//! `VERSION_ID`, the version the Device reports for its OS, so it is the
//! second place a release version is written (the first is Cargo.toml).

use crate::{Error, Version};

/// Where the distro configuration is, from the repository root.
pub const DISTRO_CONF_PATH: &str = "os/meta-tinything/conf/distro/tinything.conf";

/// `DISTRO_VERSION = "X.Y.Z"` of `conf`.
pub fn distro_version(conf: &str) -> Result<Version, Error> {
    conf.lines()
        .find_map(quoted_value)
        .ok_or(Error::NoDistroVersion)?
        .parse()
}

/// `conf` with the `DISTRO_VERSION` set to `version`, everything else as it
/// was (line endings included).
pub fn set_distro_version(conf: &str, version: Version) -> Result<String, Error> {
    let mut found = false;
    let mut out = String::with_capacity(conf.len());
    for line in conf.split_inclusive('\n') {
        if !found && quoted_value(line).is_some() {
            found = true;
            let text = line.trim_end_matches(['\r', '\n']);
            out.push_str(&format!("DISTRO_VERSION = \"{version}\""));
            out.push_str(&line[text.len()..]);
        } else {
            out.push_str(line);
        }
    }
    if found {
        Ok(out)
    } else {
        Err(Error::NoDistroVersion)
    }
}

/// The value of a `DISTRO_VERSION = "value"` line; `None` for any other line.
fn quoted_value(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("DISTRO_VERSION")?;
    let rest = rest.trim_start().strip_prefix('=')?;
    let rest = rest.trim().strip_prefix('"')?;
    rest.strip_suffix('"')
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONF: &str = "require conf/distro/superbird.conf\n\nDISTRO = \"tinything\"\nDISTRO_VERSION = \"0.1.0\"\nDISTRO_NAME = \"TinyThing OS\"\n";

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn the_distro_version_is_read() {
        assert_eq!(distro_version(CONF).unwrap(), v("0.1.0"));
    }

    #[test]
    fn only_the_distro_version_line_changes() {
        let bumped = set_distro_version(CONF, v("0.2.0")).unwrap();
        assert_eq!(bumped, CONF.replace("\"0.1.0\"", "\"0.2.0\""));
        assert_eq!(distro_version(&bumped).unwrap(), v("0.2.0"));
    }

    #[test]
    fn crlf_line_endings_and_odd_spacing_are_kept() {
        let conf = "DISTRO = \"x\"\r\nDISTRO_VERSION   =  \"0.1.0\"\r\nOTHER = \"y\"\r\n";
        assert_eq!(distro_version(conf).unwrap(), v("0.1.0"));
        assert_eq!(
            set_distro_version(conf, v("0.1.1")).unwrap(),
            "DISTRO = \"x\"\r\nDISTRO_VERSION = \"0.1.1\"\r\nOTHER = \"y\"\r\n"
        );
    }

    #[test]
    fn a_line_that_only_starts_like_it_is_not_the_version() {
        let conf = "DISTRO_VERSION_EXTRA = \"9.9.9\"\n";
        assert_eq!(distro_version(conf), Err(Error::NoDistroVersion));
        assert_eq!(
            set_distro_version(conf, v("1.0.0")),
            Err(Error::NoDistroVersion)
        );
    }

    #[test]
    fn a_value_that_is_not_a_release_version_is_an_error() {
        let conf = "DISTRO_VERSION = \"1.0.0-rc1\"\n";
        assert_eq!(
            distro_version(conf),
            Err(Error::BadVersion("1.0.0-rc1".to_owned()))
        );
    }
}
