//! Branch subcommand execution, DTOs, and output rendering.

use anyhow::Context as _;
use sekai_app::{AppError, CommitRef, ListedBranch, Ref, RefName, Revision, SekaiInstance};
use sekai_storage_local::LocalStore;
use serde::Serialize;

use crate::cli::{BranchArgs, BranchOperation};
use crate::envelope::envelope_ok;
use crate::style::Styler;

type Instance = SekaiInstance<LocalStore>;

pub async fn run(store: &str, args: &BranchArgs, style: Styler) -> anyhow::Result<()> {
    let mut instance = Instance::open(store).await?;
    match args.operation() {
        BranchOperation::List => list(&instance, store, args.json, style).await,
        BranchOperation::Create { name, start, force } => {
            create(&mut instance, name, start, force, args.json).await
        }
        BranchOperation::Delete { names, force } => {
            delete(&mut instance, names, force, args.json).await
        }
    }
}

async fn list(instance: &Instance, store: &str, json: bool, style: Styler) -> anyhow::Result<()> {
    let branches: Vec<ListedBranch> = instance
        .list_branches()
        .await
        .with_context(|| format!("branch list for {store} failed"))?;
    if json {
        let listed: Vec<BranchJson> = branches.iter().map(BranchJson::from).collect();
        println!("{}", envelope_ok("branch", &listed)?);
        return Ok(());
    }
    for branch in &branches {
        println!("{}", list_line(branch, style));
    }
    Ok(())
}

/// Create or force-move one branch and report it in one line (deviation:
/// Git prints nothing).
async fn create(
    instance: &mut Instance,
    name: &RefName,
    start: Option<&Revision>,
    force: bool,
    json: bool,
) -> anyhow::Result<()> {
    let written = instance.create_branch(name.clone(), start, force).await?;
    if json {
        println!("{}", envelope_ok("branch", &RefJson::from(&written))?);
    } else {
        println!(
            "Branch {} set to {}.",
            written.name.name.as_str(),
            written.commit
        );
    }
    Ok(())
}

/// Delete `names` in order, stopping at the first failure (deviation: Git
/// reports each failure and carries on, but a JSON run has one result).
/// A person sees each deletion as it lands; JSON reports them together.
async fn delete(
    instance: &mut Instance,
    names: &[RefName],
    force: bool,
    json: bool,
) -> anyhow::Result<()> {
    let mut deleted = Vec::with_capacity(names.len());
    for name in names {
        let record = instance.delete_branch(name.clone(), force).await?;
        if json {
            deleted.push(RefJson::from(&record));
        } else {
            println!(
                "Deleted branch {} (was {}).",
                record.name.name.as_str(),
                record.commit
            );
        }
    }
    if json {
        println!("{}", envelope_ok("branch", &deleted)?);
    }
    Ok(())
}

/// Advice for a person after a refused `-d`, as Git gives it; JSON
/// carries none.
pub(crate) fn hint(err: &anyhow::Error) -> Option<String> {
    err.chain()
        .find_map(|cause| match cause.downcast_ref::<AppError>() {
            Some(AppError::NotMerged { name }) => Some(format!(
                "If you are sure you want to delete it, run 'sekai branch -D {name}'"
            )),
            _ => None,
        })
}

/// A listed branch as Git prints it: `* ` and green for HEAD's branch,
/// two spaces for the others. HEAD's branch is listed even while unborn
/// (deviation: Git has no ref to list then).
fn list_line(branch: &ListedBranch, style: Styler) -> String {
    let name = branch.name.as_str();
    if branch.head {
        format!("* {}", style.green(name))
    } else {
        format!("  {name}")
    }
}

/// A listed branch: its full refname, its commit (`null` while unborn),
/// and whether it is HEAD's branch.
#[derive(Serialize)]
struct BranchJson {
    name: String,
    commit: Option<String>,
    head: bool,
}

/// A written or deleted branch: its full refname and the commit it names
/// now, or named before it was deleted.
#[derive(Serialize)]
struct RefJson {
    name: String,
    commit: String,
}

impl From<&CommitRef> for RefJson {
    fn from(record: &CommitRef) -> Self {
        Self {
            name: record.name.full_name(),
            commit: record.commit.to_string(),
        }
    }
}

impl From<&ListedBranch> for BranchJson {
    fn from(branch: &ListedBranch) -> Self {
        Self {
            name: Ref::branch(branch.name.clone()).full_name(),
            commit: branch.commit.map(|commit| commit.to_string()),
            head: branch.head,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser as _;
    use sekai_app::CommitId;

    fn name(raw: &str) -> RefName {
        RefName::parse(raw).unwrap()
    }

    /// Parse `sekai branch <args>` and resolve its operation.
    fn operation_of(args: &[&str], check: impl FnOnce(BranchOperation<'_>)) {
        let cli = Cli::try_parse_from(["sekai", "branch"].iter().chain(args)).unwrap();
        let Command::Branch(args) = &cli.command else {
            unreachable!("parsed as branch")
        };
        check(args.operation());
    }

    #[test]
    fn resolves_each_operation_from_its_flags() {
        operation_of(&[], |op| assert_eq!(op, BranchOperation::List));
        operation_of(&["-f"], |op| assert_eq!(op, BranchOperation::List));
        operation_of(&["dev"], |op| {
            assert_eq!(
                op,
                BranchOperation::Create {
                    name: &name("dev"),
                    start: None,
                    force: false
                }
            );
        });
        let start: Revision = "HEAD~1".parse().unwrap();
        operation_of(&["-f", "dev", "HEAD~1"], |op| {
            assert_eq!(
                op,
                BranchOperation::Create {
                    name: &name("dev"),
                    start: Some(&start),
                    force: true
                }
            );
        });
        let names = [name("a"), name("b")];
        for (args, force) in [
            (&["-d", "a", "b"][..], false),
            (&["-D", "a", "b"], true),
            (&["-f", "-d", "a", "b"], true),
            (&["-d", "a", "b", "-f"], true),
        ] {
            operation_of(args, |op| {
                assert_eq!(
                    op,
                    BranchOperation::Delete {
                        names: &names,
                        force
                    },
                    "{args:?}"
                );
            });
        }
    }

    #[test]
    fn refuses_mixed_or_incomplete_operations() {
        for args in [
            &["-d"][..],
            &["-D"],
            &["-d", "a", "-D", "b"],
            &["dev", "-d", "a"],
            &["dev", "HEAD", "extra"],
            &["bad..name"],
            &["-d", "bad..name"],
        ] {
            let parsed = Cli::try_parse_from(["sekai", "branch"].iter().chain(args));
            assert!(parsed.is_err(), "{args:?}");
        }
    }

    #[test]
    fn hints_at_force_only_for_a_refused_merge_check() {
        let not_merged = anyhow::Error::from(AppError::NotMerged {
            name: "topic".to_owned(),
        });
        assert_eq!(
            hint(&not_merged).as_deref(),
            Some("If you are sure you want to delete it, run 'sekai branch -D topic'")
        );
        let not_found = anyhow::Error::from(AppError::NotFound {
            kind: sekai_app::Lookup::Branch,
            name: "topic".to_owned(),
        });
        assert_eq!(hint(&not_found), None);
    }

    fn branch(name: &str, commit: Option<CommitId>, head: bool) -> ListedBranch {
        ListedBranch {
            name: RefName::parse(name).unwrap(),
            commit,
            head,
        }
    }

    #[test]
    fn marks_heads_branch_as_git_does() {
        let style = Styler::disabled();
        let commit = Some(CommitId([1; 32]));
        assert_eq!(list_line(&branch("main", commit, true), style), "* main");
        assert_eq!(list_line(&branch("main", None, true), style), "* main");
        assert_eq!(
            list_line(&branch("feature/x", commit, false), style),
            "  feature/x"
        );
    }

    #[test]
    fn renders_branch_json() {
        let commit = CommitId([3; 32]);
        assert_eq!(
            serde_json::to_string(&BranchJson::from(&branch("dev", Some(commit), false))).unwrap(),
            format!(r#"{{"name":"refs/heads/dev","commit":"{commit}","head":false}}"#)
        );
        assert_eq!(
            serde_json::to_string(&BranchJson::from(&branch("main", None, true))).unwrap(),
            r#"{"name":"refs/heads/main","commit":null,"head":true}"#
        );
    }

    #[test]
    fn renders_written_ref_json() {
        let commit = CommitId([4; 32]);
        assert_eq!(
            serde_json::to_string(&RefJson::from(&CommitRef::new(
                Ref::branch(name("dev")),
                commit
            )))
            .unwrap(),
            format!(r#"{{"name":"refs/heads/dev","commit":"{commit}"}}"#)
        );
    }
}
