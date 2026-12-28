//! Copies of other projects kept inside a repo, told by the folders they sit in.

const FOLDERS: [&str; 3] = ["vendor", "third_party", "node_modules"];

/// Whether the file is in a folder that holds other projects' code.
pub(crate) fn is(path: &str) -> bool {
    path.rsplit('/').skip(1).any(|p| FOLDERS.contains(&p))
}

/// `None` for a repo's own code. For a copy, the project it is a copy of as far as `path` shows it, empty when it
/// does not.
pub(crate) fn of(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let folders = &parts[..parts.len() - 1];
    // The innermost, since a copy may carry copies of its own.
    let at = folders.iter().rposition(|p| FOLDERS.contains(p))?;
    let rest = &folders[at + 1..];
    let length = match rest.first() {
        // An npm scope and its package.
        Some(first) if first.starts_with('@') => 2,
        // A Go module path: these hosts put an owner between the host and the project.
        Some(&("github.com" | "gitlab.com" | "bitbucket.org" | "golang.org")) => 3,
        Some(first) if first.contains('.') => 2,
        _ => 1,
    };
    Some(rest[..length.min(rest.len())].join("/"))
}

#[cfg(test)]
mod tests {
    use super::{is, of};

    #[test]
    fn a_copy_is_named_by_the_folders_under_the_one_that_holds_copies() {
        for (path, name) in [
            ("src/vendor.rs", None),
            ("vendored/lib.go", None),
            (
                "vendor/k8s.io/client-go/rest/client.go",
                Some("k8s.io/client-go"),
            ),
            (
                "a/vendor/github.com/google/cel-go/parser/p.go",
                Some("github.com/google/cel-go"),
            ),
            (
                "vendor/golang.org/x/text/width/width.go",
                Some("golang.org/x/text"),
            ),
            ("node_modules/@scope/pkg/index.js", Some("@scope/pkg")),
            ("x/node_modules/left-pad/index.js", Some("left-pad")),
            ("third_party/zstd/lib/common.rs", Some("zstd")),
            ("vendor/modules.go", Some("")),
        ] {
            assert_eq!(of(path).as_deref(), name, "{path}");
            assert_eq!(is(path), name.is_some(), "{path}");
        }
    }
}
