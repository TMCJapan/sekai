//! Tag subcommand execution and output rendering.

use anyhow::Context as _;
use sekai_app::{CommitRef, RefName, Revision, SekaiInstance};
use sekai_storage_local::LocalStore;

use super::branch::RefJson;
use crate::cli::{TagArgs, TagOperation};
use crate::envelope::envelope_ok;

type Instance = SekaiInstance<LocalStore>;

pub async fn run(store: &str, args: &TagArgs) -> anyhow::Result<()> {
    let mut instance = Instance::open(store).await?;
    match args.operation() {
        TagOperation::List => list(&instance, store, args.json).await,
        TagOperation::Create {
            name,
            commit,
            force,
        } => create(&mut instance, name, commit, force, args.json).await,
        TagOperation::Delete { names } => delete(&mut instance, names, args.json).await,
    }
}

/// Every tag, one name per line as Git prints them; JSON adds commits.
async fn list(instance: &Instance, store: &str, json: bool) -> anyhow::Result<()> {
    let tags: Vec<CommitRef> = instance
        .list_tags()
        .await
        .with_context(|| format!("tag list for {store} failed"))?;
    if json {
        let listed: Vec<RefJson> = tags.iter().map(RefJson::from).collect();
        println!("{}", envelope_ok("tag", &listed)?);
    } else {
        for tag in &tags {
            println!("{}", tag.name.name);
        }
    }
    Ok(())
}

/// Create or force-move one tag and report it in one line, as `branch`
/// does (deviation: Git prints nothing for a new tag).
async fn create(
    instance: &mut Instance,
    name: &RefName,
    commit: Option<&Revision>,
    force: bool,
    json: bool,
) -> anyhow::Result<()> {
    let written = instance.create_tag(name.clone(), commit, force).await?;
    if json {
        println!("{}", envelope_ok("tag", &RefJson::from(&written))?);
    } else {
        println!("Tag {} set to {}.", written.name.name, written.commit);
    }
    Ok(())
}

/// Delete `names` in order, stopping at the first failure, as `branch`
/// does (deviation: Git reports each failure and carries on, but a JSON
/// run has one result).
async fn delete(instance: &mut Instance, names: &[RefName], json: bool) -> anyhow::Result<()> {
    let mut deleted = Vec::with_capacity(names.len());
    for name in names {
        let record = instance.delete_tag(name.clone()).await?;
        if json {
            deleted.push(RefJson::from(&record));
        } else {
            println!("Deleted tag '{}' (was {})", record.name.name, record.commit);
        }
    }
    if json {
        println!("{}", envelope_ok("tag", &deleted)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser as _;

    fn name(raw: &str) -> RefName {
        RefName::parse(raw).unwrap()
    }

    /// Parse `sekai tag <args>` and resolve its operation.
    fn operation_of(args: &[&str], check: impl FnOnce(TagOperation<'_>)) {
        let cli = Cli::try_parse_from(["sekai", "tag"].iter().chain(args)).unwrap();
        let Command::Tag(args) = &cli.command else {
            unreachable!("parsed as tag")
        };
        check(args.operation());
    }

    #[test]
    fn resolves_each_operation_from_its_flags() {
        operation_of(&[], |op| assert_eq!(op, TagOperation::List));
        operation_of(&["v1"], |op| {
            assert_eq!(
                op,
                TagOperation::Create {
                    name: &name("v1"),
                    commit: None,
                    force: false
                }
            );
        });
        let commit: Revision = "HEAD~1".parse().unwrap();
        for args in [&["-f", "v1", "HEAD~1"][..], &["v1", "HEAD~1", "-f"]] {
            operation_of(args, |op| {
                assert_eq!(
                    op,
                    TagOperation::Create {
                        name: &name("v1"),
                        commit: Some(&commit),
                        force: true
                    },
                    "{args:?}"
                );
            });
        }
        operation_of(&["-d", "a", "b"], |op| {
            assert_eq!(
                op,
                TagOperation::Delete {
                    names: &[name("a"), name("b")]
                }
            );
        });
    }

    #[test]
    fn refuses_force_without_creation_and_mixed_operations() {
        for args in [
            &["-f"][..],
            &["-f", "-d", "a"],
            &["-d", "a", "-f"],
            &["-d"],
            &["v1", "-d", "a"],
            &["v1", "HEAD", "extra"],
            &["bad..name"],
            &["-d", "bad..name"],
        ] {
            let parsed = Cli::try_parse_from(["sekai", "tag"].iter().chain(args));
            assert!(parsed.is_err(), "{args:?}");
        }
    }
}
