//! Revision syntax: the subset of gitrevisions sekai adopts.
//!
//! This module checks the grammar only, so the command line can refuse a
//! malformed revision at parse time (ADR-0013). What a revision names is
//! decided against a store at run time.
//!
//! Ref names hold only ASCII alphanumerics, `.`, `_`, `-`, and `/`, and
//! are never spelled like a full commit ID, so `@`, `~`, and a 64-digit
//! hex spelling always belong to the revision syntax. A 4-63 digit hex
//! spelling is a short commit ID unless a ref shadows it at resolution
//! time, as in Git.

use alloc::string::String;
use core::{fmt, str::FromStr};

use crate::commit::CommitId;
use crate::error::RevisionError;
use crate::refs::RefName;

/// A commit-ish argument: a starting point, optionally followed by one
/// `~<n>` step to its `n`-th first-parent ancestor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    text: String,
    base: RevisionBase,
    ancestor: u32,
}

/// Where a revision starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionBase {
    /// `HEAD`, or its alias `@`.
    Head,
    /// A 64-digit hex commit ID.
    Commit(CommitId),
    /// A 4-63 digit hex prefix of a commit ID, as Git's minimum
    /// abbreviation is 4 digits. A ref of the same spelling takes
    /// precedence when resolved.
    ShortCommit(String),
    /// A tag, branch, or remote-tracking ref name, short or qualified
    /// (`tags/v1`, `refs/heads/main`). [`RefName`] refuses full
    /// commit-ID spellings, so a name never doubles as a full commit ID.
    Name(RefName),
}

impl Revision {
    /// Check `text` against the revision grammar.
    pub fn parse(text: &str) -> Result<Self, RevisionError> {
        let (base, ancestor) = match text.split_once('~') {
            Some((base, digits)) => (base, Some(digits)),
            None => (text, None),
        };
        Ok(Self {
            text: String::from(text),
            base: parse_base(base)?,
            ancestor: ancestor.map_or(Ok(0), parse_ancestor)?,
        })
    }

    /// `HEAD`, which commands read when no revision is given.
    pub fn head() -> Self {
        Self {
            text: String::from("HEAD"),
            base: RevisionBase::Head,
            ancestor: 0,
        }
    }

    /// The revision as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Where the revision starts.
    pub const fn base(&self) -> &RevisionBase {
        &self.base
    }

    /// How many first parents the `~<n>` step follows from the base; 0
    /// without one.
    pub const fn ancestor(&self) -> u32 {
        self.ancestor
    }
}

/// A `log` argument: the history of one revision, or with
/// `<exclude>..<include>` the commits `include`'s history holds and
/// `exclude`'s does not. An omitted side of `..` is `HEAD`, as in Git.
///
/// Git's `^<rev>`, `...`, and several starting points are not adopted
/// (deviation): one range with at most one excluded side covers the
/// history views sekai has. A ref name may start with `.`, but not as
/// the include side: `a...b` would then split into `a..` and `.b`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionRange {
    /// The history of one revision.
    Single(Revision),
    /// `<exclude>..<include>`.
    Between {
        /// The revision whose history the range leaves out.
        exclude: Revision,
        /// The revision whose history the range shows.
        include: Revision,
    },
}

impl RevisionRange {
    /// Check `text` against the range grammar.
    pub fn parse(text: &str) -> Result<Self, RevisionError> {
        match text.split_once("..") {
            // A ref name never holds `..`, so a second one is malformed. A
            // leading `.` is a legal ref spelling, but `a...b` splits into
            // `a..` and `.b`, so it is rejected rather than misread.
            Some((_, include)) if include.contains("..") || include.starts_with('.') => {
                Err(RevisionError::BadRange)
            }
            Some((exclude, include)) => Ok(Self::Between {
                exclude: range_side(exclude)?,
                include: range_side(include)?,
            }),
            None => Revision::parse(text).map(Self::Single),
        }
    }
}

fn range_side(side: &str) -> Result<Revision, RevisionError> {
    if side.is_empty() {
        Ok(Revision::head())
    } else {
        Revision::parse(side)
    }
}

/// An omitted side is written out as `HEAD`.
impl fmt::Display for RevisionRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Single(revision) => write!(f, "{revision}"),
            Self::Between { exclude, include } => write!(f, "{exclude}..{include}"),
        }
    }
}

impl FromStr for RevisionRange {
    type Err = RevisionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

fn parse_base(base: &str) -> Result<RevisionBase, RevisionError> {
    if base.is_empty() {
        return Err(RevisionError::Empty);
    }
    if base == "HEAD" || base == "@" {
        return Ok(RevisionBase::Head);
    }
    // `@` never appears in a ref name, so whatever follows a leading `@`
    // is a step sekai does not adopt (`@^`, `@{1}`).
    if base.starts_with('@') {
        return Err(RevisionError::BadStep);
    }
    if let Ok(id) = base.parse::<CommitId>() {
        return Ok(RevisionBase::Commit(id));
    }
    if is_short_commit(base) {
        return Ok(RevisionBase::ShortCommit(String::from(base)));
    }
    RefName::parse(base)
        .map(RevisionBase::Name)
        .map_err(RevisionError::Name)
}

/// Whether `base` spells an abbreviated commit ID: 4-63 hex digits,
/// matching Git's minimum abbreviation length.
fn is_short_commit(base: &str) -> bool {
    (4..64).contains(&base.len()) && base.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Parse what follows the `~`; `~` alone is `~1`.
///
/// Only one step is accepted. Git chains them (`HEAD~~` is `HEAD~2`), but
/// without `^` a second step adds nothing over a larger `n`, so the count
/// is written once (deviation).
fn parse_ancestor(digits: &str) -> Result<u32, RevisionError> {
    if digits.is_empty() {
        return Ok(1);
    }
    // `u32::from_str` takes a leading `+`, which is not a step.
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RevisionError::BadStep);
    }
    digits.parse().map_err(|_| RevisionError::BadStep)
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl FromStr for Revision {
    type Err = RevisionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::RefNameError;
    use alloc::string::ToString;

    fn name(raw: &str) -> RefName {
        RefName::parse(raw).unwrap()
    }

    fn parsed(text: &str) -> (RevisionBase, u32) {
        let revision = Revision::parse(text).unwrap();
        assert_eq!(revision.as_str(), text);
        (revision.base().clone(), revision.ancestor())
    }

    #[test]
    fn parses_bases() {
        assert_eq!(parsed("HEAD"), (RevisionBase::Head, 0));
        assert_eq!(parsed("@"), (RevisionBase::Head, 0));
        assert_eq!(Revision::head(), Revision::parse("HEAD").unwrap());
        assert_eq!(parsed("main"), (RevisionBase::Name(name("main")), 0));
        assert_eq!(
            parsed("origin/main"),
            (RevisionBase::Name(name("origin/main")), 0)
        );
        assert_eq!(parsed("HEAD/x"), (RevisionBase::Name(name("HEAD/x")), 0));
        let hex = "a".repeat(64);
        let id = CommitId::from_hex(hex.as_bytes()).unwrap();
        assert_eq!(parsed(&hex), (RevisionBase::Commit(id), 0));
        assert_eq!(
            parsed("dead"),
            (RevisionBase::ShortCommit(String::from("dead")), 0)
        );
        assert_eq!(
            parsed("DEADBEEF~2"),
            (RevisionBase::ShortCommit(String::from("DEADBEEF")), 2)
        );
        // Three hex digits are below Git's minimum abbreviation.
        assert_eq!(parsed("abc"), (RevisionBase::Name(name("abc")), 0));
        assert_eq!(
            parsed("a".repeat(63).as_str()),
            (RevisionBase::ShortCommit("a".repeat(63)), 0)
        );
    }

    #[test]
    fn parses_steps() {
        assert_eq!(parsed("HEAD~"), (RevisionBase::Head, 1));
        assert_eq!(parsed("@~3"), (RevisionBase::Head, 3));
        assert_eq!(parsed("HEAD~0"), (RevisionBase::Head, 0));
        assert_eq!(parsed("main~12"), (RevisionBase::Name(name("main")), 12));
        // `~` is cut before the name is checked, so `a~1` is never a name.
        assert_eq!(parsed("a~1"), (RevisionBase::Name(name("a")), 1));
    }

    #[test]
    fn refuses_what_is_not_adopted() {
        for (text, err) in [
            ("", RevisionError::Empty),
            ("~1", RevisionError::Empty),
            ("^", RevisionError::Name(RefNameError::BadChar('^'))),
            ("@^", RevisionError::BadStep),
            ("@{1}", RevisionError::BadStep),
            ("main^", RevisionError::Name(RefNameError::BadChar('^'))),
            ("main~1^2", RevisionError::BadStep),
            ("main~1~2", RevisionError::BadStep),
            ("HEAD~~", RevisionError::BadStep),
            ("main~+1", RevisionError::BadStep),
            ("main@{1}", RevisionError::Name(RefNameError::BadChar('@'))),
            ("a b", RevisionError::Name(RefNameError::BadChar(' '))),
            ("main~x", RevisionError::BadStep),
            ("main~99999999999", RevisionError::BadStep),
            (":/text", RevisionError::Name(RefNameError::BadChar(':'))),
            ("main:path", RevisionError::Name(RefNameError::BadChar(':'))),
            (
                "main..dev",
                RevisionError::Name(RefNameError::BadPath("contains '..'")),
            ),
        ] {
            assert_eq!(Revision::parse(text), Err(err), "{text:?}");
        }
    }

    fn revision(text: &str) -> Revision {
        Revision::parse(text).unwrap()
    }

    fn between(exclude: &str, include: &str) -> RevisionRange {
        RevisionRange::Between {
            exclude: revision(exclude),
            include: revision(include),
        }
    }

    #[test]
    fn parses_ranges_with_head_for_an_omitted_side() {
        for (text, range) in [
            ("main", RevisionRange::Single(revision("main"))),
            ("HEAD~2", RevisionRange::Single(revision("HEAD~2"))),
            ("main..dev", between("main", "dev")),
            ("v1..HEAD~1", between("v1", "HEAD~1")),
            ("main..", between("main", "HEAD")),
            ("..dev", between("HEAD", "dev")),
            ("..", between("HEAD", "HEAD")),
            ("a.b..c.d", between("a.b", "c.d")),
        ] {
            assert_eq!(RevisionRange::parse(text), Ok(range), "{text:?}");
        }
    }

    #[test]
    fn displays_ranges_with_head_written_out() {
        for (text, shown) in [
            ("@~1", "@~1"),
            ("main..dev", "main..dev"),
            ("main..", "main..HEAD"),
            ("..", "HEAD..HEAD"),
        ] {
            assert_eq!(RevisionRange::parse(text).unwrap().to_string(), shown);
        }
    }

    #[test]
    fn refuses_ranges_that_are_not_adopted() {
        for (text, err) in [
            ("main...dev", RevisionError::BadRange),
            ("main...", RevisionError::BadRange),
            ("main...hidden", RevisionError::BadRange),
            ("a..b..c", RevisionError::BadRange),
            ("^main", RevisionError::Name(RefNameError::BadChar('^'))),
            ("main~x..dev", RevisionError::BadStep),
            ("main..a b", RevisionError::Name(RefNameError::BadChar(' '))),
            ("", RevisionError::Empty),
        ] {
            assert_eq!(RevisionRange::parse(text), Err(err), "{text:?}");
        }
    }
}
