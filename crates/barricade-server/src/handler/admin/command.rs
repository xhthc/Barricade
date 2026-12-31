use crate::auth::AccountRole;
use barricade_protocol::packets::{AdminUserAction, CapabilityId as Cap};

pub(super) enum Operation {
    Kick(String),
    Ban(String),
    Unban,
    Whitelist(bool),
    SetRole(AccountRole),
    GoTo,
    Bring,
    MoveTo(String),
}

impl Operation {
    pub(super) fn capability(&self) -> Cap {
        match self {
            Self::Kick(_) => Cap::KICK_USER,
            Self::Ban(_) | Self::Unban => Cap::BAN_UNBAN_USER,
            Self::Whitelist(_) => Cap::MANIPULATE_WHITELIST,
            Self::SetRole(_) => Cap::CHANGE_ACCESS_LEVEL,
            Self::GoTo => Cap::TELEPORT_TO_PLAYER,
            Self::Bring | Self::MoveTo(_) => Cap::TELEPORT_OTHER,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Kick(_) => "kick",
            Self::Ban(_) => "ban",
            Self::Unban => "unban",
            Self::Whitelist(true) => "whitelist_add",
            Self::Whitelist(false) => "whitelist_remove",
            Self::SetRole(_) => "set_role",
            Self::GoTo => "teleport_self",
            Self::Bring | Self::MoveTo(_) => "teleport_player",
        }
    }
}

pub(super) struct Request {
    pub target: String,
    pub operation: Operation,
}

fn parse_role(s: &str) -> Option<AccountRole> {
    match s {
        "user" => Some(AccountRole::User),
        "moderator" => Some(AccountRole::Moderator),
        "admin" => Some(AccountRole::Admin),
        _ => None,
    }
}

fn name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.trim() == s && !s.chars().any(char::is_control)
}

// Accept the stock bare and quoted forms, not an unrestricted command string.
pub(super) fn tokens(mut line: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    loop {
        line = line.trim_start_matches(' ');
        if line.is_empty() {
            return Some(out);
        }
        if out.len() == 4 {
            return None;
        }
        if let Some(tail) = line.strip_prefix('"') {
            let (word, rest) = tail.split_once('"')?;
            if !rest.is_empty() && !rest.starts_with(' ') {
                return None;
            }
            out.push(word);
            line = rest;
        } else {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            if word.contains('"') {
                return None;
            }
            out.push(word);
            line = rest;
        }
    }
}

impl Request {
    pub(super) fn from_slash(s: &str) -> Option<Self> {
        use Operation::{Ban, GoTo, Kick, MoveTo, SetRole, Unban, Whitelist};
        let tokens = tokens(s.strip_prefix('/')?)?;
        let (target, operation) = match *tokens.as_slice() {
            ["kick" | "kickuser", target] => (target, Kick(String::new())),
            ["kick" | "kickuser", target, "-r", reason] if reason.len() <= 256 => {
                (target, Kick(reason.into()))
            }
            ["banuser", target] => (target, Ban(String::new())),
            ["banuser", target, "-r", reason] if reason.len() <= 256 => {
                (target, Ban(reason.into()))
            }
            ["unbanuser", target] => (target, Unban),
            ["addusertowhitelist", target] => (target, Whitelist(true)),
            ["removeuserfromwhitelist", target] => (target, Whitelist(false)),
            ["setaccesslevel", target, level] => (target, SetRole(parse_role(level)?)),
            ["teleport" | "tp", target] => (target, GoTo),
            [
                "teleport" | "tp" | "teleportplayer" | "tpp",
                target,
                destination,
            ] if name(destination) => (target, MoveTo(destination.into())),
            _ => return None,
        };
        name(target).then(|| Self {
            target: target.to_owned(),
            operation,
        })
    }

    pub(super) fn from_action(action: AdminUserAction) -> Option<Self> {
        use AdminUserAction as A;
        use Operation as O;
        let (target, operation) = match action {
            A::Kick { target, reason } => (target, O::Kick(reason)),
            A::Ban { target, reason } => (target, O::Ban(reason)),
            A::Unban { target } => (target, O::Unban),
            A::SetRole { target, role } => (target, O::SetRole(parse_role(&role)?)),
            A::Bring { target } => (target, O::Bring),
            A::GoTo { target } => (target, O::GoTo),
        };
        Some(Self { target, operation })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_supported_stock_forms_are_accepted() {
        let q = Request::from_slash(r#"/kickuser "Mary Jones" -r "out of bounds""#).unwrap();
        assert_eq!(q.target, "Mary Jones");
        assert!(matches!(q.operation, Operation::Kick(reason) if reason == "out of bounds"));
        for line in [
            "/setaccesslevel",
            "/setaccesslevel bob owner",
            "/banuser bob -ip",
            "/kick \"broken",
            "/tpp a b c",
            "/adduser name secret",
            "/kick \"a\"b",
        ] {
            assert!(Request::from_slash(line).is_none());
        }
    }
}
