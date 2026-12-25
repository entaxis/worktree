//! Files of one commit, written into a file for a program to read.
//!
//! No path of a caller reaches Git. The service reads the trees of the commit by their ids, level by
//! level, and looks for each name in them itself, octet for octet, so no name is a pattern and no
//! link is followed. A file is read by the id of its content, as Git stores it.

use crate::digest::{hash_reader, hex};
use crate::process::{self, Input, fed};
use crate::work::{git_in, not_understood};
use b10x_worktree::work::{FilesRequest, SHOW_TOO_LARGE};
use b10x_worktree_domain::{FilePath, Refusal};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read as _;

/// The first line of the file, with the version of its form.
const FILES_FORM: &str = "worktree-files/1";

/// What the file says of one path.
enum Found {
    Text(String),
    Gone,
    NotText,
    TooLarge,
}

impl Found {
    /// The line for `path`, whose number is how many lines the content takes.
    fn line(&self, path: &FilePath) -> String {
        let (word, lines) = match self {
            Self::Text(text) => ("text", text.matches('\n').count() + 1),
            Self::Gone => ("gone", 0),
            Self::NotText => ("not-text", 0),
            Self::TooLarge => ("too-large", 0),
        };
        format!("{word} {lines} {}\n", path.as_str())
    }
}

/// The mode and the id of `name` in `tree`, which is as Git stores it: entries of a mode, a name
/// and `octets` of an id.
fn entry_of(
    mut tree: &[u8],
    name: &str,
    octets: usize,
) -> Result<Option<(String, String)>, Refusal> {
    let broken = || not_understood("Git stores a tree in another form");
    while !tree.is_empty() {
        let end = tree.iter().position(|octet| *octet == 0);
        let (head, rest) = tree.split_at(end.ok_or_else(broken)?);
        let id = rest.get(1..=octets).ok_or_else(broken)?;
        let space = head.iter().position(|octet| *octet == b' ');
        let (mode, named) = head.split_at(space.ok_or_else(broken)?);
        if &named[1..] == name.as_bytes() {
            return Ok(Some((String::from_utf8_lossy(mode).into_owned(), hex(id))));
        }
        tree = &rest[1 + octets..];
    }
    Ok(None)
}

/// The trees of `names`, in their order.
fn trees(request: &FilesRequest<'_>, names: &[String]) -> Result<Vec<Vec<u8>>, Refusal> {
    let mut command = git_in(request.repository);
    command.args(["cat-file", "--batch"]);
    let asked = fed((names.join("\n") + "\n").into_bytes());
    let answered = process::run(&mut command, asked, process::everything)?.success()?;
    let mut rest = answered.as_slice();
    let mut trees = Vec::new();
    for _ in names {
        let broken = || not_understood("Git gave no tree of the commit");
        let end = rest.iter().position(|octet| *octet == b'\n');
        let (head, content) = rest.split_at(end.ok_or_else(broken)?);
        let head = String::from_utf8_lossy(head);
        let ["tree", length] = head.split(' ').skip(1).collect::<Vec<_>>()[..] else {
            return Err(broken());
        };
        let length: usize = length.parse().map_err(|_| broken())?;
        let tree = content.get(1..=length).ok_or_else(broken)?;
        trees.push(tree.to_vec());
        rest = content.get(length + 2..).ok_or_else(broken)?;
    }
    Ok(trees)
}

/// The id of the content of each file of `request`, where the commit has a regular file of the name.
fn contents(request: &FilesRequest<'_>) -> Result<Vec<Option<String>>, Refusal> {
    let mut found = vec![None; request.files.len()];
    let commit = request.commit.as_str();
    let octets = commit.len() / 2;
    // The paths that go on, by the tree their next name is in.
    let mut level: BTreeMap<String, Vec<(usize, std::str::Split<'_, char>)>> = BTreeMap::new();
    let all = request.files.iter().map(FilePath::parts).enumerate();
    level.insert(format!("{commit}^{{tree}}"), all.collect());
    while !level.is_empty() {
        let names: Vec<String> = level.keys().cloned().collect();
        let mut next: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for (tree, paths) in trees(request, &names)?.iter().zip(level.into_values()) {
            for (at, mut parts) in paths {
                let Some(name) = parts.next() else { continue };
                let Some((mode, id)) = entry_of(tree, name, octets)? else {
                    continue;
                };
                let last = parts.clone().next().is_none();
                if last && mode.starts_with("100") {
                    found[at] = Some(id);
                } else if !last && mode == "40000" {
                    next.entry(id).or_default().push((at, parts));
                }
            }
        }
        level = next;
    }
    Ok(found)
}

/// How long each of `contents` is.
fn lengths(request: &FilesRequest<'_>, contents: &[&String]) -> Result<Vec<u64>, Refusal> {
    if contents.is_empty() {
        return Ok(Vec::new());
    }
    let mut command = git_in(request.repository);
    command.args(["cat-file", "--batch-check=%(objecttype) %(objectsize)"]);
    let asked: String = contents.iter().flat_map(|id| [id.as_str(), "\n"]).collect();
    let answered = process::run(&mut command, fed(asked.into_bytes()), process::everything)?;
    let answered = String::from_utf8_lossy(&answered.success()?).into_owned();
    let lengths: Option<Vec<u64>> = answered
        .lines()
        .map(|line| line.strip_prefix("blob ")?.parse().ok())
        .collect();
    lengths
        .filter(|lengths| lengths.len() == contents.len())
        .ok_or_else(|| not_understood("Git gave no length of a content"))
}

/// The content `id`, which has `length` octets.
fn read(request: &FilesRequest<'_>, id: &str, length: u64) -> Result<Vec<u8>, Refusal> {
    let mut command = git_in(request.repository);
    command.args(["cat-file", "blob", id]);
    let content = process::run(&mut command, Input::Nothing, move |output| {
        let mut content = Vec::new();
        output
            .take(length.saturating_add(1))
            .read_to_end(&mut content)?;
        Ok(content)
    })?
    .success()?;
    if content.len() as u64 == length {
        Ok(content)
    } else {
        Err(not_understood("Git gave a content of another length"))
    }
}

/// The whole file for `request`, with its SHA-256.
pub(crate) fn whole(request: &FilesRequest<'_>) -> Result<(String, String), Refusal> {
    let contents = contents(request)?;
    let known: Vec<&String> = contents.iter().flatten().collect();
    let mut lengths = lengths(request, &known)?.into_iter();
    let mut head = format!(
        "{FILES_FORM}\nfiles {}\ncommit {}\ncount {}\n",
        request.id,
        request.commit.as_str(),
        request.files.len()
    );
    // What the file has at least: the head, where each file not looked at yet is one left out.
    let left_out = |(path, content): (&FilePath, &Option<String>)| {
        let found = content.as_ref().map_or(Found::Gone, |_| Found::TooLarge);
        found.line(path).len() as u64
    };
    let least = request.files.iter().zip(&contents).map(left_out);
    let mut length = head.len() as u64 + 1 + least.sum::<u64>();
    if length > request.bytes {
        return Err(Refusal::new(
            SHOW_TOO_LARGE,
            format!(
                "the head of the file alone is longer than the {} bytes the settings allow",
                request.bytes
            ),
        ));
    }
    let mut texts = String::new();
    for (path, content) in request.files.iter().zip(&contents) {
        let left_out = left_out((path, content));
        let mut found = Found::Gone;
        if let (Some(id), Some(octets)) = (content, content.as_ref().and_then(|_| lengths.next())) {
            // Its line is no shorter than one with a single digit.
            let least = Found::Text(String::new()).line(path).len() as u64;
            let rest = request.bytes - (length - left_out);
            found = if octets > request.file_bytes || octets.saturating_add(least + 1) > rest {
                Found::TooLarge
            } else {
                match String::from_utf8(read(request, id, octets)?) {
                    Ok(text) if !text.contains('\0') => Found::Text(text),
                    _ => Found::NotText,
                }
            };
            if let Found::Text(_) = &found
                && found.line(path).len() as u64 + octets + 1 > rest
            {
                found = Found::TooLarge;
            }
        }
        let line = found.line(path);
        length = length - left_out + line.len() as u64;
        head.push_str(&line);
        if let Found::Text(text) = found {
            length += text.len() as u64 + 1;
            let _ = writeln!(texts, "{text}");
        }
    }
    let whole = head + "\n" + &texts;
    let (sha256, _) = hash_reader(whole.as_bytes())
        .map_err(|error| Refusal::new("shown-file-not-written", error.to_string()))?;
    Ok((whole, sha256))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_octet_for_octet() {
        let mut tree = Vec::new();
        for (mode, name, id) in [
            ("100644", "a", 1),
            ("40000", "a b", 2),
            ("120000", "ab", 0),
            ("100755", "ü", 4),
        ] {
            tree.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            tree.extend_from_slice(&[id; 20]);
        }
        let entry = |name: &str| entry_of(&tree, name, 20).unwrap();
        for (name, mode, id) in [
            ("a", "100644", "01"),
            ("a b", "40000", "02"),
            ("ab", "120000", "00"),
            ("ü", "100755", "04"),
        ] {
            assert_eq!(entry(name), Some((mode.into(), id.repeat(20))), "{name}");
        }
        for name in ["A", "b", "a*", "a ", "u\u{308}", ""] {
            assert_eq!(entry(name), None, "{name}");
        }
        assert_eq!(entry_of(&[], "a", 20).unwrap(), None);
        for broken in [&tree[..5], &tree[..12], &b"100644\0"[..]] {
            assert!(entry_of(broken, "z", 20).is_err(), "{broken:?}");
        }
    }
}
