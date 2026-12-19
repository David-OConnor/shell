//! Basic git integration: For `sync`, displaying info about the current branch
//! if in a folder which contains a repo, and cloning by name from saved roots.

use std::path::Path;

use crate::quiet_command;

/// Maximum number of branch-name characters shown in the prompt before we
/// truncate.
const BRANCH_NAME_MAX: usize = 10;

/// `git clone` options whose value is a separate argument, e.g. `-b main`.
/// Skipped when looking for the repository argument, so `clone -b main foo`
/// doesn't take `main` for the repository.
const CLONE_VALUE_OPTS: &[&str] = &[
    "-b",
    "--branch",
    "-o",
    "--origin",
    "-u",
    "--upload-pack",
    "-c",
    "--config",
    "-j",
    "--jobs",
    "--depth",
    "--reference",
    "--reference-if-able",
    "--separate-git-dir",
    "--shallow-since",
    "--shallow-exclude",
    "--template",
    "--filter",
    "--server-option",
    "--bundle-uri",
    "--revision",
    "--ref-format",
];

pub const BRANCH_PREFIX: &str = " br: ";

/// Detect the current git branch; used for displaying prior to the input prompt.
pub fn current_branch(cwd: &Path) -> Option<String> {
    let output = quiet_command("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(cwd)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Truncates the branch name for display, e.g. prior to the prompt. Keeps this line's size
/// under control if the branch name is long.
pub fn truncate_branch(name: &str, max: usize) -> String {
    let chars: Vec<char> = name.chars().collect();

    if chars.len() <= max {
        name.to_string()
    } else {
        let prefix: String = chars.into_iter().take(max).collect();
        format!("{prefix}...")
    }
}

/// Render the branch slot for a prompt, so the user can see the current directory
/// is a git repo, and what branch is active.
pub(crate) fn branch_indicator(branch: Option<&str>) -> String {
    match branch {
        Some(b) => format!("{BRANCH_PREFIX}{}", truncate_branch(b, BRANCH_NAME_MAX)),
        None => String::new(),
    }
}

/// For the words of a `git clone` (or `clone`) command line, the index of the
/// repository argument: the first word after `clone` that isn't an option or
/// an option's value. This is past the last word when the repository hasn't
/// been typed yet. `None` when the line isn't a clone command.
pub(crate) fn clone_repo_index(words: &[&str]) -> Option<usize> {
    let mut i = match words {
        ["git", "clone", ..] => 2,
        ["clone", ..] => 1,
        _ => return None,
    };
    while let Some(&w) = words.get(i) {
        if w == "--" {
            return Some(i + 1);
        }
        if !w.starts_with('-') {
            break;
        }
        if CLONE_VALUE_OPTS.contains(&w) {
            i += 1;
        }
        i += 1;
    }
    Some(i)
}

struct CloneCommand<'a> {
    prefix: &'a str,
    repo: &'a str,
    args: &'a str,
    rest: &'a str,
}

/// Split off subsequent commands so only the clone is retried.
fn clone_command(line: &str) -> Option<CloneCommand<'_>> {
    if !line.starts_with("git") && !line.starts_with("clone") {
        return None;
    }

    let mut words = Vec::new();
    let mut start = 0;
    let mut end = line.len();
    let mut quote = None;

    for (i, c) in line.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if matches!(c, ';' | '&' | '|' | '\n') || (i == start && c == '#') {
            end = i;
            break;
        } else if c.is_whitespace() {
            if i > start {
                words.push(&line[start..i]);
            }
            start = i + c.len_utf8();
        }
    }

    if start < end {
        words.push(&line[start..end]);
    }

    let repo = *words.get(clone_repo_index(&words)?)?;
    let start = repo.as_ptr() as usize - line.as_ptr() as usize;

    let args = line[start + repo.len()..end].trim_end();

    Some(CloneCommand {
        prefix: &line[..start],
        repo,
        args,
        rest: &line[start + repo.len() + args.len()..],
    })
}

/// True for a bare repository name like `shell` or `my-project.git`: one that
/// can be appended to a clone root, as opposed to a URL or a path.
pub(crate) fn is_bare_repo_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A single shell-safe prefix without a trailing slash or embedded password.
pub fn normalize_clone_root(root: &str) -> Option<&str> {
    let root = root.trim().trim_end_matches('/');

    if root.is_empty()
        || root.starts_with(['-', '@'])
        || root.ends_with(':')
        || root.contains("::")
        || !root
            .chars()
            .all(|c| c.is_alphanumeric() || "-._~:/@+%=".contains(c))
    {
        return None;
    }

    if let Some((scheme, rest)) = root.split_once("://") {
        let authority = rest.split('/').next()?;

        if scheme.is_empty()
            || (authority.is_empty() && scheme != "file")
            || authority
                .rsplit_once('@')
                .is_some_and(|(user, _)| user.contains(':'))
        {
            return None;
        }
    }

    Some(root)
}

/// Learn roots only from full URLs and scp-style SSH addresses.
pub fn clone_root(line: &str) -> Option<String> {
    let url = clone_command(line)?.repo;
    let url = url.trim_matches(['"', '\'']).trim_end_matches('/');

    // Byte index where the URL's path starts; the root must end at or after it.
    let path_start = if let Some(i) = url.find("://") {
        i + 3
    } else {
        // scp-style `[user@]host:path`. As in git, a slash before the first
        // colon makes it a local path, as does a one-letter host (a Windows
        // drive, e.g. `C:`).
        let colon = url.find(':')?;
        if colon < 2 || url[..colon].contains(['/', '\\']) {
            return None;
        }

        colon + 1
    };

    let slash = url.rfind('/')?;

    if slash < path_start {
        return None;
    }

    normalize_clone_root(&url[..slash]).map(str::to_owned)
}

/// Try each root in order. Both PowerShell 7 and sh stop at the first success.
pub fn expand_clone(line: &str, roots: &[String], cwd: Option<&Path>) -> Option<String> {
    if roots.is_empty() {
        return None;
    }

    let CloneCommand {
        prefix,
        repo: name,
        args,
        rest,
    } = clone_command(line)?;

    if !is_bare_repo_name(name) || cwd.is_some_and(|d| d.join(name).exists()) {
        return None;
    }

    let mut roots = roots
        .iter()
        .filter_map(|r| normalize_clone_root(r))
        .peekable();
    let mut out = String::new();

    while let Some(root) = roots.next() {
        if !out.is_empty() {
            out.push_str(" || ");
        }

        // Missing private repos can prompt for credentials before Git tries the next host.
        if roots.peek().is_some() && (root.starts_with("https://") || root.starts_with("http://")) {
            out.push_str("git -c credential.interactive=false ");
            out.push_str(prefix.strip_prefix("git").unwrap_or(prefix).trim_start());
        } else {
            out.push_str(prefix);
        }

        out.push_str(root);
        out.push('/');
        out.push_str(name);
        out.push_str(args);
    }

    if out.is_empty() {
        return None;
    }

    out.push_str(rest);

    Some(out)
}
