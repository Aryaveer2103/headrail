//! Plain rules that point at changes worth a closer look.
//!
//! These are simple text rules. They miss things and they are sometimes wrong,
//! and no result ever means that a change is safe.

use crate::diff::{Diff, LineKind, TextDiff};
use crate::path::RepoPath;
use crate::status::Change;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    PossibleSecret,
    TestsDeleted,
    TestsSkipped,
    ChecksRemoved,
    LargeDeletion,
    AutomationChanged,
    PermissionsChanged,
    NewDependency,
    LockFile,
    Generated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub rule: Rule,
    /// What was found, in a few words. Never contains the secret itself.
    pub what: String,
    /// The line in the diff to show, if there is one.
    pub line: Option<usize>,
}

impl Rule {
    pub fn title(self) -> &'static str {
        match self {
            Self::PossibleSecret => "Possible secret",
            Self::TestsDeleted => "Tests deleted",
            Self::TestsSkipped => "Tests skipped",
            Self::ChecksRemoved => "Test checks removed",
            Self::LargeDeletion => "Large deletion",
            Self::AutomationChanged => "Automation changed",
            Self::PermissionsChanged => "Permissions changed",
            Self::NewDependency => "New dependency",
            Self::LockFile => "Lock file changed",
            Self::Generated => "Generated file",
        }
    }

    pub fn why(self) -> &'static str {
        match self {
            Self::PossibleSecret => {
                "This looks like a password or key. Once it is committed and pushed, other people can read it, even if you delete it later."
            }
            Self::TestsDeleted => {
                "Deleting a test can make a problem disappear without fixing it. Check that the test was really not needed any more."
            }
            Self::TestsSkipped => {
                "A skipped test no longer checks anything, but the test run still passes."
            }
            Self::ChecksRemoved => {
                "A test with fewer checks passes more easily. Make sure it still tests what it should."
            }
            Self::LargeDeletion => {
                "Many lines were removed. Check that nothing you need went with them."
            }
            Self::AutomationChanged => {
                "This file decides what runs automatically, often with access to your accounts and secrets."
            }
            Self::PermissionsChanged => "This changes what a file or a program is allowed to do.",
            Self::NewDependency => {
                "This adds code written by someone else. Check that the name is spelled right and that you trust it."
            }
            Self::LockFile => {
                "This file decides which exact versions get installed. It should only change together with your dependencies."
            }
            Self::Generated => {
                "A tool normally writes this file, so edits by hand may be lost. It may not belong in the repo at all."
            }
        }
    }

    /// Worth reading first.
    pub fn is_serious(self) -> bool {
        matches!(
            self,
            Self::PossibleSecret
                | Self::TestsDeleted
                | Self::TestsSkipped
                | Self::ChecksRemoved
                | Self::LargeDeletion
                | Self::AutomationChanged
        )
    }
}

const LARGE_DELETION: usize = 100;

/// Checks one changed file. `diff` is `None` when it is too large to read.
pub fn check(path: &RepoPath, change: Change, diff: Option<&Diff>) -> Vec<Warning> {
    let full = path.to_string();
    let lower = full.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let mut out: Vec<Warning> = Vec::new();
    let mut add = |rule, what: String, line| out.push(Warning { rule, what, line });
    let test_file = is_test_file(&full);
    let text = diff.and_then(Diff::text);

    if change != Change::Deleted {
        if is_secret_file(name) {
            add(
                Rule::PossibleSecret,
                format!("{name} is a file that usually holds secrets"),
                None,
            );
        } else if let Some(t) = text
            && let Some((i, kind)) = added(t).find_map(|i| secret_kind(&line(t, i)).map(|k| (i, k)))
        {
            add(Rule::PossibleSecret, kind.to_owned(), Some(i));
        }
    }
    if test_file && change == Change::Deleted {
        add(
            Rule::TestsDeleted,
            "The whole test file was deleted".into(),
            None,
        );
    } else if let Some(t) = text {
        let count = |k: LineKind, f: &dyn Fn(&str) -> bool| {
            (0..t.lines.len())
                .filter(|i| t.lines[*i].kind == k && f(line(t, *i).trim()))
                .count()
        };
        let first = |k: LineKind, f: &dyn Fn(&str) -> bool| {
            (0..t.lines.len()).find(|i| t.lines[*i].kind == k && f(line(t, *i).trim()))
        };
        let (gone, new) = (
            count(LineKind::Delete, &is_test),
            count(LineKind::Add, &is_test),
        );
        if gone > new {
            let n = gone - new;
            add(
                Rule::TestsDeleted,
                if n == 1 {
                    "1 test was removed".into()
                } else {
                    format!("{n} tests were removed")
                },
                first(LineKind::Delete, &is_test),
            );
        }
        if count(LineKind::Add, &skips_test) > count(LineKind::Delete, &skips_test) {
            add(
                Rule::TestsSkipped,
                "A test is now skipped, or others are".into(),
                first(LineKind::Add, &skips_test),
            );
        }
        if test_file && gone <= new {
            let (g, n) = (
                count(LineKind::Delete, &is_check),
                count(LineKind::Add, &is_check),
            );
            if g > n {
                add(
                    Rule::ChecksRemoved,
                    if g - n == 1 {
                        "1 check was removed".into()
                    } else {
                        format!("{} checks were removed", g - n)
                    },
                    first(LineKind::Delete, &is_check),
                );
            }
        }
    }
    if let Some(t) = text {
        let (a, d) = (t.added(), t.deleted());
        if d >= a + LARGE_DELETION {
            add(
                Rule::LargeDeletion,
                format!("{} fewer lines than before", d - a),
                None,
            );
        }
    }
    if is_automation(&lower) {
        add(
            Rule::AutomationChanged,
            "This runs automatically".into(),
            None,
        );
    }
    if let Some(d) = diff
        && d.new_mode & 0o111 != 0
        && d.new_mode & 0o170000 == 0o100000
        && d.old_mode & 0o111 == 0
    {
        add(
            Rule::PermissionsChanged,
            "This file can now be run as a program".into(),
            None,
        );
    } else if let Some(t) = text
        && let Some(i) = added(t).find(|i| grants_permission(&line(t, *i)))
    {
        add(
            Rule::PermissionsChanged,
            "More access is given here".into(),
            Some(i),
        );
    }
    if is_lock_file(name) {
        add(Rule::LockFile, "Exact versions changed".into(), None);
    } else if let Some(t) = text {
        let old: Vec<String> = (0..t.lines.len())
            .filter(|i| t.lines[*i].kind != LineKind::Add)
            .filter_map(|i| dependency(name, &line(t, i)))
            .collect();
        let new: Vec<(usize, String)> = added(t)
            .filter_map(|i| Some((i, dependency(name, &line(t, i))?)))
            .filter(|(_, n)| !old.contains(n))
            .collect();
        if let Some((i, first)) = new.first() {
            let what = if new.len() == 1 {
                format!("Adds {first}")
            } else {
                format!("Adds {first} and {} more", new.len() - 1)
            };
            add(Rule::NewDependency, what, Some(*i));
        }
    }
    let marked = text.is_some_and(|t| {
        (0..t.lines.len().min(12)).any(|i| {
            let l = line(t, i);
            t.lines[i].new.max(t.lines[i].old) <= 12
                && (l.contains("@generated") || l.contains("DO NOT EDIT"))
        })
    });
    if !is_lock_file(name) && (marked || is_generated(&lower)) {
        add(Rule::Generated, "Made by a tool".into(), None);
    }
    out.sort_by_key(|w| w.rule);
    out
}

fn line(t: &TextDiff, i: usize) -> String {
    let b = t.bytes(i);
    String::from_utf8_lossy(&b[..b.len().min(2000)]).into_owned()
}

fn added(t: &TextDiff) -> impl Iterator<Item = usize> + '_ {
    (0..t.lines.len()).filter(|i| t.lines[*i].kind == LineKind::Add)
}

pub fn is_test_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    let mut parts: Vec<&str> = lower.split('/').collect();
    let name = parts.pop().unwrap_or("");
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let code = [
        "rs", "py", "js", "jsx", "ts", "tsx", "mjs", "cjs", "go", "java", "kt", "rb", "php", "cs",
        "c", "cc", "cpp", "swift", "scala", "ex", "exs", "dart", "sh", "lua", "vue", "svelte",
    ];
    if !code.contains(&ext) {
        return false;
    }
    let original = path.rsplit('/').next().unwrap_or("");
    parts.iter().any(|p| {
        matches!(
            *p,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e"
        )
    }) || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || stem.ends_with(".test")
        || stem.ends_with(".spec")
        || ["java", "kt", "cs", "php", "swift", "scala"].contains(&ext)
            && original
                .split('.')
                .next()
                .is_some_and(|s| s.ends_with("Test") || s.ends_with("Tests"))
}

fn starts_with_any(l: &str, any: &[&str]) -> bool {
    any.iter().any(|a| l.starts_with(a))
}

fn starts_test(l: &str) -> bool {
    starts_with_any(
        l,
        &[
            "#[test]",
            "#[tokio::test",
            "#[rstest",
            "def test_",
            "async def test_",
            "it(",
            "test(",
            "it.each",
            "test.each",
            "func Test",
            "@Test",
            "TEST(",
            "TEST_F(",
            "[Fact]",
            "[Theory]",
            "[Test]",
            "public function test",
        ],
    )
}

/// A test that is still there, even if it is skipped.
fn is_test(l: &str) -> bool {
    starts_test(l)
        || starts_with_any(
            l,
            &[
                "it.skip(",
                "test.skip(",
                "it.only(",
                "test.only(",
                "it.todo(",
                "test.todo(",
                "xit(",
                "xtest(",
            ],
        )
}

fn skips_test(l: &str) -> bool {
    starts_with_any(
        l,
        &[
            "#[ignore",
            "@pytest.mark.skip",
            "@pytest.mark.xfail",
            "@unittest.skip",
            "pytest.skip(",
            "it.skip(",
            "test.skip(",
            "describe.skip(",
            "it.only(",
            "test.only(",
            "describe.only(",
            "it.todo(",
            "test.todo(",
            "xit(",
            "xtest(",
            "xdescribe(",
            "t.Skip(",
            "t.SkipNow(",
            "@Disabled",
            "@Ignore",
            "[Ignore",
            "GTEST_SKIP(",
        ],
    ) || l.contains("Skip = \"")
}

fn is_check(l: &str) -> bool {
    starts_with_any(
        l,
        &[
            "assert",
            "expect(",
            "self.assert",
            "debug_assert",
            "t.Error",
            "t.Fatal",
            "require.",
            "XCTAssert",
            "EXPECT_",
            "ASSERT_",
            "$this->assert",
            "Assert.",
        ],
    )
}

fn is_secret_file(name: &str) -> bool {
    let example = ["example", "sample", "template", "dist"]
        .iter()
        .any(|e| name.contains(e));
    !example
        && (name == ".env"
            || name.starts_with(".env.")
            || matches!(
                name,
                "id_rsa"
                    | "id_ed25519"
                    | "id_ecdsa"
                    | "credentials.json"
                    | ".npmrc"
                    | ".pypirc"
                    | ".netrc"
                    | "secrets.yml"
                    | "secrets.yaml"
            )
            || name.ends_with(".pem")
            || name.ends_with(".p12")
            || name.ends_with(".pfx")
            || name.ends_with(".keystore"))
}

fn secret_kind(l: &str) -> Option<&'static str> {
    // A known start followed by enough characters of the right sort.
    let shape = |start: &str, min: usize| {
        l.match_indices(start).any(|(i, _)| {
            let alone = l[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            alone
                && l[i + start.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                    .count()
                    >= min
        })
    };
    if l.contains("-----BEGIN ") && l.contains("PRIVATE KEY") {
        return Some("A private key");
    }
    if shape("ghp_", 30) || shape("gho_", 30) || shape("ghs_", 30) || shape("github_pat_", 30) {
        return Some("A GitHub token");
    }
    if shape("glpat-", 20) {
        return Some("A GitLab token");
    }
    if shape("AKIA", 16) || shape("ASIA", 16) {
        return Some("An Amazon (AWS) key");
    }
    if shape("AIza", 30) {
        return Some("A Google API key");
    }
    if shape("sk-", 24) || shape("sk_live_", 16) || shape("rk_live_", 16) {
        return Some("A secret API key");
    }
    if shape("xoxb-", 16) || shape("xoxp-", 16) || shape("xapp-", 16) {
        return Some("A Slack token");
    }
    // name = "value" with a telling name and a value that is not a placeholder.
    let at = l.find(['=', ':'])?;
    let key: String = l[..at]
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if ![
        "password",
        "passwd",
        "secret",
        "secretkey",
        "apikey",
        "accesstoken",
        "authtoken",
        "privatekey",
        "token",
    ]
    .iter()
    .any(|k| key.ends_with(k))
    {
        return None;
    }
    let v = l[at + 1..].trim_start_matches(['=', ' ', ':']);
    let q = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let v = &v[1..];
    let v = &v[..v.find(q)?];
    let low = v.to_lowercase();
    let fake = [
        "example",
        "changeme",
        "change_me",
        "your",
        "placeholder",
        "xxx",
        "dummy",
        "test",
        "todo",
        "<",
        "${",
        "{{",
        "...",
        "****",
    ]
    .iter()
    .any(|f| low.contains(f));
    (v.len() >= 8 && !v.contains(' ') && !fake).then_some("A password or token written in the code")
}

fn is_automation(p: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    p.starts_with(".github/workflows/")
        || p.starts_with(".github/actions/")
        || p.starts_with(".circleci/")
        || p.starts_with(".husky/")
        || p.starts_with(".githooks/")
        || p.starts_with(".gitea/workflows/")
        || p.starts_with(".forgejo/workflows/")
        || matches!(
            name,
            ".gitlab-ci.yml"
                | "jenkinsfile"
                | "azure-pipelines.yml"
                | ".travis.yml"
                | "bitbucket-pipelines.yml"
                | ".pre-commit-config.yaml"
                | "lefthook.yml"
        )
}

fn grants_permission(l: &str) -> bool {
    let t = l.trim().trim_start_matches("- ");
    let write = t.split_once(':').is_some_and(|(k, v)| {
        v.trim() == "write"
            && matches!(
                k.trim(),
                "contents"
                    | "actions"
                    | "packages"
                    | "pull-requests"
                    | "id-token"
                    | "deployments"
                    | "issues"
                    | "checks"
                    | "statuses"
                    | "pages"
                    | "security-events"
            )
    });
    write
        || t == "permissions: write-all"
        || t.contains("chmod 777")
        || t.contains("chmod -R 777")
        || t.contains("--dangerously-skip-permissions")
}

fn is_lock_file(name: &str) -> bool {
    matches!(
        name,
        "package-lock.json"
            | "npm-shrinkwrap.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lock"
            | "bun.lockb"
            | "cargo.lock"
            | "poetry.lock"
            | "uv.lock"
            | "pipfile.lock"
            | "gemfile.lock"
            | "composer.lock"
            | "go.sum"
            | "flake.lock"
            | "pubspec.lock"
            | "mix.lock"
            | "deno.lock"
    )
}

/// The dependency that a line in a well-known project file adds.
fn dependency(file: &str, l: &str) -> Option<String> {
    let t = l.trim();
    let fine = |s: &str| {
        !s.is_empty()
            && s.len() < 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./@".contains(c))
    };
    let name = match file {
        "package.json" | "composer.json" => {
            let (k, v) = t.trim_end_matches(',').split_once(':')?;
            let v = v.trim().trim_matches('"');
            let version = v.starts_with(['^', '~', '>', '*'])
                || v.starts_with("workspace:")
                || v.starts_with("github:")
                || v.starts_with("git")
                || v.starts_with("npm:")
                || v == "latest"
                || (v.starts_with(|c: char| c.is_ascii_digit()) && v.contains('.'));
            let k = k.trim().trim_matches('"');
            (version && !matches!(k, "version" | "node" | "npm")).then_some(k)?
        }
        "cargo.toml" => {
            let (k, v) = t.split_once('=')?;
            let (k, v) = (k.trim(), v.trim());
            let own = [
                "version",
                "edition",
                "rust-version",
                "name",
                "resolver",
                "license",
            ]
            .contains(&k);
            let version = v.strip_prefix('"').is_some_and(|v| {
                v.starts_with(|c: char| c.is_ascii_digit() || "^~=><*".contains(c))
            });
            let table = v.starts_with('{')
                && ["version", "git", "path", "workspace"]
                    .iter()
                    .any(|w| v.contains(w));
            (!own && (version || table)).then_some(k)?
        }
        "go.mod" => {
            let t = t.strip_prefix("require ").unwrap_or(t);
            let (k, v) = t.split_once(' ')?;
            (v.starts_with('v') && k.contains('.')).then_some(k)?
        }
        "gemfile" => t
            .strip_prefix("gem ")?
            .split(',')
            .next()?
            .trim()
            .trim_matches(['"', '\'']),
        "pyproject.toml" => {
            let q = t
                .trim_end_matches(',')
                .strip_prefix('"')?
                .strip_suffix('"')?;
            let end = q.find(['>', '=', '<', '~', '!', '[', ' ', ';'])?;
            &q[..end]
        }
        f if f.starts_with("requirements") && f.ends_with(".txt") => {
            if t.starts_with(['#', '-']) {
                return None;
            }
            t.split(['>', '=', '<', '~', '!', '[', ' ', ';', '#'])
                .next()?
        }
        _ => return None,
    };
    fine(name).then(|| name.to_owned())
}

fn is_generated(p: &str) -> bool {
    p.split('/').rev().skip(1).any(|d| {
        matches!(
            d,
            "node_modules" | "dist" | "__pycache__" | ".next" | "target" | "__generated__"
        )
    }) || [
        ".min.js",
        ".min.css",
        ".pb.go",
        "_pb2.py",
        ".g.dart",
        ".generated.ts",
        ".js.map",
        ".css.map",
    ]
    .iter()
    .any(|e| p.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{Content, compare};

    fn rules(path: &str, old: &str, new: &str) -> Vec<Rule> {
        let change = if new.is_empty() {
            Change::Deleted
        } else if old.is_empty() {
            Change::New
        } else {
            Change::Modified
        };
        let d = Diff {
            old_mode: 0o100644,
            new_mode: 0o100644,
            content: compare(old.as_bytes(), new.as_bytes()),
        };
        check(&path.into(), change, Some(&d))
            .into_iter()
            .map(|w| w.rule)
            .collect()
    }

    #[test]
    fn deleted_skipped_and_weakened_tests() {
        assert_eq!(
            rules("tests/pay.rs", "fn a() {}\n", ""),
            [Rule::TestsDeleted]
        );
        assert_eq!(
            rules(
                "src/lib.rs",
                "#[test]\nfn a() {}\n#[test]\nfn b() {}\n",
                "#[test]\nfn b() {}\n"
            ),
            [Rule::TestsDeleted]
        );
        assert_eq!(
            rules(
                "a.test.ts",
                "it('x', () => {})\n",
                "it.skip('x', () => {})\n"
            ),
            [Rule::TestsSkipped]
        );
        assert_eq!(
            rules(
                "test_a.py",
                "def test_a():\n    assert f() == 1\n",
                "def test_a():\n    f()\n"
            ),
            [Rule::ChecksRemoved]
        );
        assert_eq!(
            rules(
                "test_a.py",
                "def test_a():\n    assert f() == 1\n",
                "def test_a():\n    assert f() == 2\n"
            ),
            []
        );
        assert_eq!(rules("tests/README.md", "x\n", ""), [], "not a test");
    }

    #[test]
    fn secrets_are_found_and_never_repeated() {
        let key = format!("ghp_{}", "a1B2".repeat(9));
        let d = Diff {
            old_mode: 0,
            new_mode: 0o100644,
            content: compare(b"", format!("x\nlet t = \"{key}\";\n").as_bytes()),
        };
        let w = check(&"a.rs".into(), Change::New, Some(&d));
        assert_eq!((w[0].rule, w[0].line), (Rule::PossibleSecret, Some(1)));
        assert!(!w[0].what.contains(&key));
        assert_eq!(
            rules("c.py", "", "DB_PASSWORD = 'hunter2hunter2'\n"),
            [Rule::PossibleSecret]
        );
        assert_eq!(
            rules("k", "", "-----BEGIN OPENSSH PRIVATE KEY-----\n"),
            [Rule::PossibleSecret]
        );
        assert_eq!(rules(".env", "", "A=1\n"), [Rule::PossibleSecret]);
        for fine in [
            "password = \"your-password-here\"\n",
            "token = os.environ['TOKEN_NAME_X']\n",
            "let task-123 = \"sk-\"\n",
            "// password: ask the team\n",
            "tokens: \"abcdefghijk\"\n",
        ] {
            assert_eq!(rules("c.py", "", fine), [], "{fine}");
        }
        assert_eq!(rules(".env.example", "", "A=1\n"), []);
    }

    #[test]
    fn dependencies_lock_files_automation_and_generated_files() {
        assert_eq!(
            rules(
                "package.json",
                "{\n \"name\": \"x\"\n}\n",
                "{\n \"name\": \"x\",\n \"left-pad\": \"^1.0.0\"\n}\n"
            ),
            [Rule::NewDependency]
        );
        assert_eq!(
            rules("package.json", "\"a\": \"^1.0.0\"\n", "\"a\": \"^2.0.0\"\n"),
            [],
            "only a new version"
        );
        assert_eq!(
            rules(
                "a/Cargo.toml",
                "[dependencies]\n",
                "[dependencies]\nserde = \"1\"\n"
            ),
            [Rule::NewDependency]
        );
        assert_eq!(
            rules("requirements.txt", "a\n", "a\nrequests==2.0\n"),
            [Rule::NewDependency]
        );
        assert_eq!(rules("Cargo.lock", "a\n", "b\n"), [Rule::LockFile]);
        assert_eq!(
            rules(".github/workflows/ci.yml", "a\n", "a\n  contents: write\n"),
            [Rule::AutomationChanged, Rule::PermissionsChanged]
        );
        assert_eq!(rules("web/dist/app.js", "", "x\n"), [Rule::Generated]);
        assert_eq!(
            rules("a.go", "", "// Code generated by x. DO NOT EDIT.\n"),
            [Rule::Generated]
        );
    }

    #[test]
    fn size_and_mode() {
        let old = "x\n".repeat(150);
        assert_eq!(rules("a.rs", &old, "y\n"), [Rule::LargeDeletion]);
        let d = Diff {
            old_mode: 0o100644,
            new_mode: 0o100755,
            content: Content::Same,
        };
        assert_eq!(
            check(&"run".into(), Change::Modified, Some(&d))[0].rule,
            Rule::PermissionsChanged
        );
        assert_eq!(check(&"run".into(), Change::Modified, None), []);
    }
}
