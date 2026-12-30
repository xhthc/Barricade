use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    #[serde(alias = "Open")]
    Open,
    #[serde(alias = "AutoCreate")]
    AutoCreate,
    #[serde(alias = "Whitelist")]
    Whitelist,
}

pub(crate) struct AuthPolicy {
    pub(super) mode: AuthMode,
    pub(super) allow_empty: bool,
    checksums: Option<[String; 3]>,
}
impl AuthPolicy {
    pub(crate) fn new(
        mode: AuthMode,
        allow_empty: bool,
        totals: Option<[Option<&str>; 3]>,
    ) -> Result<Self, &'static str> {
        let checksums = if let Some([lua, script, animation]) = totals {
            let pin = |value: Option<&str>| {
                value.filter(|v|v.len()==32 && v.bytes().all(|c|c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
                .map(str::to_owned).ok_or("checksum enforcement needs all three trusted lowercase 32-hex content digests")
            };
            Some([pin(lua)?, pin(script)?, pin(animation)?])
        } else {
            None
        };
        Ok(Self {
            mode,
            allow_empty,
            checksums,
        })
    }
    pub(crate) fn requires_checksum(&self) -> bool {
        self.checksums.is_some()
    }
    pub(crate) fn matches_totals(&self, lua: &str, script: &str, animation: &str) -> bool {
        self.checksums
            .as_ref()
            .is_some_and(|pins| pins[0] == lua && pins[1] == script && pins[2] == animation)
    }
}
