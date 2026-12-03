//! The repository's test command, run inside the Sandbox before each push (`design/AGENT-LAYER.md`, journey A3 step 7;
//! `build/BUILD-PLAN.md`, AM3-WP6 and LF-19's "a task whose tests fail"), pure: the parse of the file that names it,
//! and the Sandbox's report of one run. The box's gate on a receive-pack is `TaskBox::test_gate`.
//!
//! - **The file.** `TEST_FILE` on the base's default branch, read by the controller at the task's first start through
//!   the host's `raw-content` route (`raw_url`) under `graftyard-agent`'s installation token, and kept in the box, so a
//!   resumed Sandbox runs the same command. It is under `agent::PROTECTED_PATHS` (`.github/agents/**`), so no agent
//!   can change it. The format is minimal: a top-level `test:` key whose value is one command on the same line, plain
//!   or quoted (`test_command`). No file, or no `test:` key, is no gate.
//! - **The run.** The controller hands the command to the Sandbox as `GRAFTYARD_TEST`. Before each push the harness
//!   runs it and reports `{"tested": {"commit": "<sha>", "ok": true|false, "exit": n}}` to the report host
//!   (`TaskEvent::Tested`).

use serde::{Deserialize, Serialize};

use crate::refs::ObjectId;

/// The file on the base's default branch that names the test command.
pub const TEST_FILE: &str = ".github/agents/graftyard.yml";

/// Where the controller reads `TEST_FILE` of `base` on the install's `host`: `raw-content` at `HEAD`, the base's
/// default branch (`graftyard_api::raw::plan`), `https://<host>/<owner>/<repo>/raw/HEAD/<TEST_FILE>`. The edge
/// serves raw there on every install, since it runs without host isolation. The route answers the file's bytes, and
/// 404 for a missing file or a repository the caller cannot read.
pub fn raw_url(host: &str, base: &crate::controller::RepoRef) -> String {
    format!("https://{host}/{}/{}/raw/HEAD/{TEST_FILE}", base.owner.as_str(), base.name.as_str())
}

/// The command `TEST_FILE`'s text names: `None` with no top-level `test:` key, or the reason (naming the file) the
/// task fails for a value that is not one command on one line. Only lines that start at column 0 with `test:` are
/// read; other keys, comments, and `---` are ignored. The value is a plain scalar (a trailing ` #` comment dropped), a
/// single-quoted one (`''` for `'`), or a double-quoted one (`\"` and `\\` only). A second `test:` key, an empty
/// value, a block scalar (`|`, `>`), a flow collection, an anchor, alias, or tag, a value that goes on to the next
/// line, a plain value holding `: `, and `~` or `null` are refused.
pub fn test_command(text: &str) -> Result<Option<Box<str>>, String> {
    let bad = |why: &str| Err(format!("{TEST_FILE}: {why}"));
    let lines: Vec<&str> = text.strip_prefix('\u{feff}').unwrap_or(text).lines().collect();
    let mut found = None;
    for (i, line) in lines.iter().enumerate() {
        let Some(rest) = line.strip_prefix("test:") else { continue };
        if found.is_some() {
            return bad("`test:` is given twice");
        }
        if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
            return bad("`test:` must be followed by a space and the command");
        }
        let next = lines[i + 1..].iter().find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
        if next.is_some_and(|l| l.starts_with([' ', '\t'])) {
            return bad("the test command must be one line, on the `test:` line");
        }
        found = Some(scalar(rest.trim()).map_err(|why| format!("{TEST_FILE}: {why}"))?);
    }
    Ok(found)
}

/// One scalar on one line, as `test_command` takes it.
fn scalar(v: &str) -> Result<Box<str>, &'static str> {
    let out = if let Some(q) = v.strip_prefix(['\'', '"']) {
        let double = v.starts_with('"');
        let mut out = String::new();
        let mut it = q.chars().peekable();
        loop {
            match it.next().ok_or("a quoted test command must close on its line")? {
                '\'' if !double && it.peek() == Some(&'\'') => {
                    it.next();
                    out.push('\'');
                }
                '\'' if !double => break,
                '"' if double => break,
                '\\' if double => match it.next() {
                    Some(c @ ('"' | '\\')) => out.push(c),
                    _ => return Err("a double-quoted test command may escape only \\\" and \\\\"),
                },
                c => out.push(c),
            }
        }
        let rest: String = it.collect();
        let comment = rest.starts_with([' ', '\t']) && rest.trim_start().starts_with('#');
        if !rest.trim().is_empty() && !comment {
            return Err("nothing but a ` #` comment may follow the quoted test command");
        }
        out
    } else {
        let plain = v.find(" #").map_or(v, |i| &v[..i]).trim_end();
        if plain.starts_with(['|', '>', '[', '{', '&', '*', '!', '%', '@', '`', ',', '#']) || plain.starts_with("- ") {
            return Err("the test command must be one plain or quoted string, not a block, list, map, or tag");
        }
        if plain.contains(": ") || plain.ends_with(':') {
            return Err("a test command holding `: ` must be quoted");
        }
        if matches!(plain, "~" | "null" | "Null" | "NULL") {
            return Err("the test command is null");
        }
        plain.to_owned()
    };
    if out.trim().is_empty() {
        return Err("the test command is empty");
    }
    Ok(out.into())
}

/// One run of the test command, as the Sandbox reports it, `TaskEvent::Tested`'s body: `{"commit": "<40 hex>", "ok":
/// bool, "exit": n}`. A Sandbox can say anything about its own run: this is a gate against broken output, not a
/// security boundary (`TaskBox::test_gate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tested {
    #[serde(with = "hex")]
    pub commit: ObjectId,
    pub ok: bool,
    pub exit: i32,
}

/// An `ObjectId` as 40 lower-case hex digits.
mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use crate::refs::ObjectId;

    pub fn serialize<S: Serializer>(o: &ObjectId, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&o.hex())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ObjectId, D::Error> {
        let s = String::deserialize(d)?;
        ObjectId::parse_hex(s.as_bytes()).ok_or_else(|| D::Error::custom("a commit is 40 lower-case hex digits"))
    }
}
