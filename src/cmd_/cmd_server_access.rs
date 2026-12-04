// Copyright (c) 2021 Dallas Lyons <dallasdlyons@gmail.com>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

//! server-access: lists the users and groups that may attach (-l), or
//! adds (-a), removes (-d) or changes (-r, -w) the entry of one.

#![forbid(unsafe_code)]

use crate::cmd_::context::{AclChange, CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope};
use crate::server_acl::AclId;
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_flag};

pub static CMD_SERVER_ACCESS_ENTRY: cmd_entry = cmd_entry {
    name: "server-access",
    alias: None,

    args: args_parse::new("adglrw", 0, 1, None),
    usage: "[-adglrw] [-t target-pane] [user|group]",

    flags: cmd_flag::CMD_CLIENT_CANFAIL,
    exec: CmdExec::Ctx(cmd_server_access_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// What server-access reports, with C's messages. `kind` is "user" or
/// "group".
#[derive(Debug, thiserror::Error)]
enum ServerAccessError {
    #[error("missing user or group argument")]
    MissingArgument,
    #[error("unknown {kind}: {name}")]
    Unknown { kind: &'static str, name: String },
    #[error("{0} owns the server, can't change access")]
    Owner(String),
    #[error("-a and -d cannot be used together")]
    AddAndDelete,
    #[error("-r and -w cannot be used together")]
    ReadAndWrite,
    #[error("{kind} {name} not found")]
    NotFound { kind: &'static str, name: String },
    #[error("{kind} {name} is already added")]
    AlreadyAdded { kind: &'static str, name: String },
}

/// Prints the access list as "name (U,W)": U or G for a user or a group,
/// R or W for read only or write access. Root is left out.
fn cmd_server_access_list(ctx: &mut CmdCtx<'_>) {
    for (id, read_only) in ctx.acl() {
        let (kind, name) = match id {
            AclId::User(0) => continue,
            AclId::User(uid) => ('U', ctx.host().user_name(uid)),
            AclId::Group(gid) => ('G', ctx.host().group_name(gid)),
        };
        let name = name.map_or_else(|| "unknown".to_string(), |n| String::from_utf8_lossy(&n).into_owned());
        let access = if read_only { 'R' } else { 'W' };
        ctx.print(format!("{name} ({kind},{access})"));
    }
}

/// Lists the access list, or changes the entry of the user (or group
/// with -g) the argument names once it is expanded as a format for the
/// target client. The owner of the server and root cannot be changed.
fn cmd_server_access_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.has('l') {
        cmd_server_access_list(ctx);
        return Ok(CmdFlow::Done);
    }
    let Some(arg) = args.string(0) else {
        return Err(ServerAccessError::MissingArgument.into());
    };

    let scope = FormatScope::Entities(FormatEntities {
        client: ctx.target_client().map(|c| c.id),
        ..FormatEntities::default()
    });
    let arg = ctx.host().expand(&scope, &[], None, arg).unwrap_or_default();

    let group = args.has('g');
    let kind = if group { "group" } else { "user" };
    let found = if arg.is_empty() {
        None
    } else if group {
        ctx.host().group_by_name(&arg).map(|(gid, name)| (AclId::Group(gid), name))
    } else {
        ctx.host().user_by_name(&arg).map(|(uid, name)| (AclId::User(uid), name))
    };
    let Some((id, name)) = found else {
        let name = String::from_utf8_lossy(&arg).into_owned();
        return Err(ServerAccessError::Unknown { kind, name }.into());
    };
    let name = String::from_utf8_lossy(&name).into_owned();

    if let AclId::User(uid) = id
        && (uid == 0 || uid == ctx.host().uid())
    {
        return Err(ServerAccessError::Owner(name).into());
    }
    if args.has('a') && args.has('d') {
        return Err(ServerAccessError::AddAndDelete.into());
    }
    if args.has('w') && args.has('r') {
        return Err(ServerAccessError::ReadAndWrite.into());
    }

    // Every question is asked before the first change: the changes are
    // made once the command returns.
    let present = ctx.acl().iter().any(|&(entry, _)| entry == id);
    if args.has('d') {
        if !present {
            return Err(ServerAccessError::NotFound { kind, name }.into());
        }
        ctx.change_acl(AclChange::Deny(id));
        return Ok(CmdFlow::Done);
    }
    if args.has('a') {
        if present {
            return Err(ServerAccessError::AlreadyAdded { kind, name }.into());
        }
        // -r or -w may come with -a.
        ctx.change_acl(AclChange::Allow(id));
    } else if args.has('r') || args.has('w') {
        // -r or -w adds the entry if there is none.
        ctx.change_acl(AclChange::Allow(id));
    }

    if args.has('w') {
        ctx.change_acl(AclChange::AllowWrite(id));
    } else if args.has('r') {
        ctx.change_acl(AclChange::DenyWrite(id));
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::CmdEffect;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::global::with_acl;
    use crate::server_acl::ServerAcl;

    const OWNER: u32 = 1000;

    fn host() -> TestHost {
        TestHost {
            plain: true,
            users: vec![(0, b"root".to_vec()), (OWNER, b"me".to_vec()), (65534, b"nobody".to_vec())],
            groups: vec![(100, b"users".to_vec())],
            uid: OWNER,
            ..TestHost::default()
        }
    }

    /// Runs server-access on an access list with root, the owner and
    /// `extra`, and returns its output, its ACL changes or its error.
    fn run(flags: &[(char, Option<&str>)], values: &[&str], extra: &[(AclId, bool)]) -> Result<(Vec<String>, Vec<AclChange>), String> {
        with_acl(|acl| {
            *acl = ServerAcl::new(OWNER);
            for &(id, read_only) in extra {
                acl.allow(id);
                if read_only {
                    acl.deny_write(id);
                }
            }
        });
        let a = args(flags, values);
        let mut c = ctx_with(&a, parts(), host());
        cmd_server_access_exec(&mut c).map_err(|e| e.to_string())?;
        let effects = c.take_effects();
        let changes = effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::Acl(change) => Some(*change),
                _ => None,
            })
            .collect();
        Ok((printed(&effects), changes))
    }

    #[test]
    fn list() {
        let (lines, _) = run(
            &[('l', None)],
            &[],
            &[(AclId::User(65534), true), (AclId::User(4242), false), (AclId::Group(100), false)],
        )
        .unwrap();
        assert_eq!(lines, ["me (U,W)", "unknown (U,W)", "nobody (U,R)", "users (G,W)"]);
    }

    #[test]
    fn errors() {
        let e = |flags: &[(char, Option<&str>)], values: &[&str]| run(flags, values, &[]).unwrap_err();
        assert_eq!(e(&[], &[]), "missing user or group argument");
        assert_eq!(e(&[], &["nosuch"]), "unknown user: nosuch");
        assert_eq!(e(&[('g', None)], &["nosuch"]), "unknown group: nosuch");
        assert_eq!(e(&[], &[""]), "unknown user: ");
        assert_eq!(e(&[('a', None)], &["me"]), "me owns the server, can't change access");
        assert_eq!(e(&[('a', None)], &["root"]), "root owns the server, can't change access");
        assert_eq!(e(&[('a', None), ('d', None)], &["nobody"]), "-a and -d cannot be used together");
        assert_eq!(e(&[('r', None), ('w', None)], &["nobody"]), "-r and -w cannot be used together");
        assert_eq!(e(&[('d', None)], &["nobody"]), "user nobody not found");
        assert_eq!(
            run(&[('a', None), ('g', None)], &["users"], &[(AclId::Group(100), false)]).unwrap_err(),
            "group users is already added"
        );
    }

    #[test]
    fn changes() {
        let nobody = AclId::User(65534);
        let ch = |flags: &[(char, Option<&str>)], extra: &[(AclId, bool)]| run(flags, &["nobody"], extra).unwrap().1;
        assert_eq!(ch(&[('a', None)], &[]), [AclChange::Allow(nobody)]);
        assert_eq!(ch(&[('a', None), ('r', None)], &[]), [AclChange::Allow(nobody), AclChange::DenyWrite(nobody)]);
        assert_eq!(ch(&[('w', None)], &[]), [AclChange::Allow(nobody), AclChange::AllowWrite(nobody)]);
        assert_eq!(ch(&[('d', None)], &[(nobody, false)]), [AclChange::Deny(nobody)]);
        assert!(ch(&[], &[]).is_empty(), "no flag changes nothing");
    }
}
