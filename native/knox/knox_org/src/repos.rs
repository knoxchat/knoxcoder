// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One Department over several repositories (`multiRepo.ts`, ORG-141). The first folder of the workspace is the primary repo, which has the
//! store and the settings; the others have an id. A ticket names its repo, and its scope, checkout, queue and landings are those of that repo.
//!
//! Tickets that must land together are in [`landing::linked`](crate::landing::linked).

use crate::department::{Department, LOG};
use crate::ports::is_binary_token;
use crate::session::Section;
use crate::types::*;
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;

const MAX_SECTION: usize = 12_000;

/// The ids of the folders after the first, made of their names (`repoIdsFor`).
pub fn repo_ids<'a>(roots: &[&'a str]) -> Vec<(String, &'a str)> {
    let mut used = HashSet::new();
    let mut ids = Vec::new();
    for root in roots.iter().skip(1) {
        let name = root.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
        let slug = re!(r"[^a-z0-9-]+").replace_all(&name, "-");
        let slug = slug.trim_matches('-');
        let id = if slug.starts_with(|first: char| first.is_ascii_lowercase()) { slug.to_string() } else { format!("repo-{slug}") };
        let mut unique = id[..id.len().min(40)].to_string();
        for n in 2.. {
            if used.insert(unique.clone()) {
                break;
            }
            unique = format!("{}-{n}", &id[..id.len().min(36)]);
        }
        ids.push((unique, *root));
    }
    ids
}

/// The contracts that a ticket depends on in other repos, for the prompt of its author: the files are on the tree there, and not in the
/// checkout of the ticket.
pub async fn contract_sections(department: &Department, ticket: &Ticket) -> Result<Vec<Section>> {
    let mut sections = Vec::new();
    for id in &ticket.deps {
        let Some(provider) = department.store.get::<Ticket>(id)? else { continue };
        if provider.kind != TicketType::Contract || provider.repo == ticket.repo || !provider.state.is_landed() {
            continue;
        }
        let site = department.site(provider.repo.as_deref())?;
        let place = provider.repo.as_deref().unwrap_or("primary");
        let mut files = Vec::new();
        for path in provider.scope.iter().filter(|path| !path.contains(['*', '?', '['])) {
            match site.ports.lander.read(path).await {
                Ok(text) => files.extend(text.filter(|text| !is_binary_token(text)).map(|text| format!("--- {place}:{path}\n{text}"))),
                Err(error) => LOG.warn(format_args!("{id}: {place}:{path} cannot be read: {error:#}")),
            }
        }
        if files.is_empty() {
            continue;
        }
        let body = files.join("\n\n");
        let body = if js::len(&body) > MAX_SECTION { format!("{}\n… [cut]", js::truncate(&body, MAX_SECTION)) } else { body };
        sections.push(Section::new(format!("Contract from repo {place} ({id}, landed)"), body));
    }
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{PM, TestDepartment, strings, ticket};

    #[test]
    fn repos_are_named_after_their_folders() {
        let long = format!("/w/{}", "x".repeat(50));
        let ids = |roots: &[&str]| repo_ids(roots).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(&["/w/api", "/w/web", "/x/web", "/w/9lives/", "C:\\Work\\My Shop"]), ["web", "web-2", "repo-9lives", "my-shop"]);
        assert_eq!(ids(&["/w/api", &long, &long, "/a/9", "/b/9"]), ["x".repeat(40), format!("{}-2", "x".repeat(36)), "repo-9".into(), "repo-9-2".into()]);
        assert_eq!(ids(&[]), [""; 0]);
        assert_eq!(repo_ids(&["/w/api", "/w/web/"]), [("web".to_string(), "/w/web/")]);
    }

    #[tokio::test]
    async fn a_contract_of_another_repo_comes_with_the_ticket() {
        let mut world = TestDepartment::new();
        world.add_repo("web");
        world.tree.set("src/api.ts", Some("export function greet"));
        let contract = Ticket { kind: TicketType::Contract, state: TicketState::Landed, scope: strings(&["src/api.ts", "src/*.d.ts", "gone.ts"]), ..ticket(1) };
        for provider in [contract.clone(), Ticket { state: TicketState::Queued, ..ticket(2) }, Ticket { kind: TicketType::Feature, ..contract }] {
            let id = if provider.kind == TicketType::Feature && provider.state.is_landed() { "KX-3".into() } else { provider.id.clone() };
            world.store.put(&Ticket { id, ..provider }, PM).unwrap();
        }
        let deps = strings(&["KX-1", "KX-2", "KX-3", "KX-9"]);
        let consumer = Ticket { repo: Some("web".into()), deps: deps.clone(), ..ticket(4) };
        let sections = contract_sections(&world, &consumer).await.unwrap();
        assert_eq!(sections, [Section::new("Contract from repo primary (KX-1, landed)", "--- primary:src/api.ts\nexport function greet")]);
        assert_eq!(contract_sections(&world, &Ticket { repo: None, ..consumer.clone() }).await.unwrap(), []);
        world.tree.set("src/api.ts", Some(&"x".repeat(20_000)));
        let body = contract_sections(&world, &consumer).await.unwrap().remove(0).body;
        assert!(body.ends_with("x\n… [cut]") && js::len(&body) == MAX_SECTION + 8);
    }
}
