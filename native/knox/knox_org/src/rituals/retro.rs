// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What went wrong in an epic, and what to change about it (`rituals/retro.ts`, ORG-086). Code reads the problems from the records and
//! numbers them `F1…`. The Engineering Manager proposes work for the backlog and rules for the charters, and code keeps what cites a
//! problem. The CEO approves each rule, and it may change the text of a charter and nothing else: what a role may do never changes through
//! a retro (contract I-5).

use super::librarian::{Lessons, Trigger};
use super::postmortem::{Fact, Source};
use super::{Dropped, known_cites};
use crate::board::EffectOutcome;
use crate::charter::{Charter, CharterOrigin, CharterSet};
use crate::crew::Crew;
use crate::department::{LOG, NewMemo, Office, Proposal};
use crate::org_files::OrgFiles;
use crate::outputs;
use crate::scorecard::{Move, TrackRecord};
use crate::session::Section;
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail, ensure};
use indexmap::IndexSet;
use knox_brain::recipes::merge3::unified;
use knox_util::js;
use std::collections::{BTreeMap, HashSet};

const MAX_FACTS: usize = 60;
const MAX_RULES: usize = 3;
/// The Librarian hears of at most so many tickets.
const MAX_LESSONS: usize = 2;

/// A problem of an epic (`RetroFact`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub fact: Fact,
    pub tickets: Vec<String>,
}

/// `RetroResult`
#[derive(Clone, Debug, Default)]
pub struct Retro {
    pub problems: Vec<Problem>,
    pub action_items: Vec<Ticket>,
    pub proposals: Vec<DecisionRequest>,
    pub dropped: Vec<Dropped>,
    pub memo_id: Option<String>,
    /// Why there is none.
    pub skipped: Option<String>,
}

/// What went wrong in an epic, from the log, the ledger, the handoffs and the budget (`retroFacts`).
pub fn problems_of(office: &Office, epic_id: &str) -> Result<Vec<Problem>> {
    let record = TrackRecord::load(&office.store)?;
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    let tickets: Vec<&Ticket> = record.tickets.iter().filter(|ticket| ticket.epic_id.as_deref() == Some(epic_id)).collect();
    let ids: HashSet<&str> = tickets.iter().map(|ticket| ticket.id.as_str()).collect();
    for Ticket { id, .. } in &tickets {
        let moves = record.moves_of(id);
        let of_ticket = || vec![id.clone()];
        for (at, Move { state, actor, reason, .. }) in moves.iter().enumerate() {
            let reason = reason.as_deref().unwrap_or("no reason");
            if at > 0 && Move::is_bounce(moves[at - 1].state, *state) {
                found.push((format!("{id} bounced by the merge queue: {reason}"), of_ticket()));
            }
            if *state == TicketState::Escalated {
                found.push((format!("{id} escalated by {actor}: {reason}"), of_ticket()));
            }
        }
        let rounds = moves.iter().filter(|step| step.state == TicketState::ChangesRequested).count();
        if rounds >= 2 {
            found.push((format!("{id} needed {rounds} rounds of review changes"), of_ticket()));
        }
    }
    let of_epic = |entry: &&LedgerEntry| entry.epic_id.as_deref() == Some(epic_id) || entry.ticket_id.as_deref().is_some_and(|id| ids.contains(id));
    let ledger: Vec<&LedgerEntry> = record.ledger.iter().filter(of_epic).collect();
    let mut reds: BTreeMap<&str, (usize, IndexSet<String>)> = BTreeMap::new();
    for entry in ledger.iter().filter(|entry| entry.oracle == Some(LedgerOracle::Fail)) {
        let (count, tickets) = reds.entry(&entry.seat).or_default();
        *count += 1;
        tickets.extend(entry.ticket_id.clone());
    }
    for (seat, (count, tickets)) in reds {
        let tickets: Vec<String> = tickets.into_iter().collect();
        let on = if tickets.is_empty() { "the epic".into() } else { tickets.join(", ") };
        found.push((format!("{seat} had {count} red verify run(s) on {on}"), tickets));
    }
    for Handoff { from, ticket_id, reason, gotchas, .. } in office.store.all::<Handoff>()? {
        if ids.contains(ticket_id.as_str()) && !matches!(reason, HandoffReason::Reassign | HandoffReason::EndOfShift) {
            let gotcha = gotchas.first().map(|gotcha| format!(": {gotcha}")).unwrap_or_default();
            found.push((format!("{from} handed off {ticket_id} ({reason}){gotcha}"), vec![ticket_id]));
        }
    }
    let spent: i64 = ledger.iter().map(|entry| entry.tokens_in + entry.tokens_out).sum();
    let budget = office.store.get::<Epic>(epic_id)?.and_then(|epic| epic.budget?.tokens).filter(|budget| *budget > 0);
    if let Some(budget) = budget.filter(|budget| spent > *budget) {
        found.push((format!("{epic_id} spent {spent} tokens of a {budget} budget"), Vec::new()));
    }
    let numbered = found.into_iter().take(MAX_FACTS).zip(1..);
    Ok(numbered.map(|((text, tickets), n)| Problem { fact: Fact { id: format!("F{n}"), text }, tickets }).collect())
}

impl Crew {
    pub async fn hold_retro(&self, epic_id: &str) -> Result<Retro> {
        let skipped = |problems, why: String| Ok(Retro { problems, skipped: Some(why), ..Retro::default() });
        let Some(manager) = self.first_of(&[OrgRole::EngineeringManager, OrgRole::HeadOfEngineering]) else {
            return skipped(Vec::new(), "no Engineering Manager seat".into());
        };
        let manager = manager.id();
        let problems = problems_of(self, epic_id)?;
        if problems.is_empty() {
            return skipped(problems, "nothing went wrong".into());
        }
        let charters: BTreeMap<&str, &Charter> = self.chart.seats.iter().map(|seat| (seat.charter.name.as_str(), &seat.charter)).collect();
        let line = |Problem { fact, .. }: &Problem| format!("{}: {}", fact.id, fact.text);
        let lines: Vec<String> = problems.iter().map(line).collect();
        let names: Vec<&str> = charters.keys().copied().collect();
        let sections = vec![
            Section::new(format!("What went wrong in {epic_id}"), lines.join("\n")),
            Section::new("Charters you may propose a rule for", names.join(", ")),
        ];
        let task = format!(
            "Run the retro for {epic_id}. For each real problem above, propose at most one concrete action item (a ticket with checkable acceptance and scope paths) or one charter rule (a single line added to a role's rules). Cite the fact ids. Skip anything that was a one-off."
        );
        let asked = self.ask::<outputs::Retro>(manager, task, |seat| {
            (seat.epic_id, seat.sections, seat.max_steps) = (Some(epic_id.into()), sections, Some(6));
        });
        let draft = match asked.await? {
            Ok(answer) => answer.draft,
            Err(error) => return skipped(problems, format!("retro session failed: {error:#}")),
        };
        let mut retro = Retro { problems, ..Retro::default() };
        let of_epic = self.store.all::<Ticket>()?.into_iter().filter(|ticket| ticket.epic_id.as_deref() == Some(epic_id)).map(|ticket| ticket.id);
        let ids: IndexSet<String> = retro.problems.iter().map(|problem| problem.fact.id.clone()).chain(of_epic).collect();
        const UNCITED: &str = "cites no fact from this retro";
        let source = Source { from: format!("Retro action item for {epic_id}"), reason: format!("retro {epic_id}"), author: manager, missing: UNCITED };
        retro.action_items = self.file_action_items(&source, &draft.action_items, &ids, None, &mut retro.dropped)?;
        for rule in draft.charter_rules.iter().take(MAX_RULES) {
            let cites = known_cites(&rule.cites, &ids);
            let proposed = match charters.get(rule.charter.as_str()) {
                _ if cites.is_empty() => Err(UNCITED.into()),
                None => Err("no such charter in this org".into()),
                Some(charter) => changed_charter(charter, &rule.rule),
            };
            let (before, after) = match proposed {
                Ok(texts) => texts,
                Err(reason) => {
                    retro.dropped.push(Dropped::new(format!("{}: {}", rule.charter, rule.rule), reason));
                    continue;
                }
            };
            let name = &rule.charter;
            let diff = unified(&format!("{name}.md"), Some(&before), Some(&after), 80);
            let proposal = Proposal {
                from: manager,
                question: format!("Retro {epic_id}: add a rule to the {name} charter? \"{}\" ({})", rule.rule, cites.join(", ")),
                approve: ("Add the rule".into(), Some(format!("Writes .knoxcoder/org/roles/{name}.md (workspace override).\n{diff}"))),
                decline: ("Leave the charter as it is", None),
                advice: None,
                blocking: Vec::new(),
                effect: DecisionEffect {
                    kind: DecisionEffectKind::CharterChange,
                    target: name.clone(),
                    data: Some([("content".into(), after), ("before".into(), before)].into_iter().collect()),
                },
            };
            retro.proposals.push(self.propose(proposal, &source.reason)?);
        }

        let mut lines = vec![draft.summary, String::new(), "What went wrong:".into()];
        lines.extend(retro.problems.iter().map(|problem| format!("- {} {}", problem.fact.id, problem.fact.text)));
        if !retro.action_items.is_empty() {
            lines.extend([String::new(), "Action items:".into()]);
            lines.extend(retro.action_items.iter().map(|ticket| format!("- {} {}", ticket.id, ticket.title)));
        }
        if !retro.proposals.is_empty() {
            lines.extend([String::new(), "Charter changes waiting for you:".into()]);
            lines.extend(retro.proposals.iter().map(|proposal| format!("- {} {}", proposal.id, proposal.question)));
        }
        let memo = NewMemo { from: manager, to: CEO_SEAT_ID, subject: format!("Retro {epic_id}"), body: lines.join("\n"), links: &[epic_id.into()] };
        retro.memo_id = Some(self.send(memo, &source.reason)?.id);
        self.file_retro_lessons(epic_id, &retro.problems).await;
        Ok(retro)
    }

    /// The Librarian hears of the tickets that the problems are about.
    async fn file_retro_lessons(&self, epic_id: &str, problems: &[Problem]) {
        let tickets: IndexSet<&String> = problems.iter().flat_map(|problem| &problem.tickets).collect();
        for ticket in tickets.into_iter().take(MAX_LESSONS) {
            let about = problems.iter().filter(|problem| problem.tickets.contains(ticket));
            let about: Vec<String> = about.map(|problem| format!("{}: {}", problem.fact.id, problem.fact.text)).collect();
            let lessons = Lessons {
                notes: vec![Section::new(format!("Retro {epic_id}"), about.join("\n"))],
                cites: problems.iter().map(|problem| problem.fact.id.clone()).collect(),
                ..Lessons::of(ticket, Trigger::Retro)
            };
            if let Err(error) = self.file_lessons(lessons).await {
                LOG.warn(format_args!("{epic_id}: the lesson of {ticket} is not filed: {error:#}"));
            }
        }
    }
}

/// The text of a charter before and after one more rule, or why the rule is not taken.
fn changed_charter(charter: &Charter, rule: &str) -> Result<(String, String), String> {
    if rule.contains('\n') || re!(r"^---|^\s*[a-zA-Z]+:\s").is_match(rule) {
        return Err("a rule is one line of prose".into());
    }
    let before = charter.text().map_err(|_| "the charter text could not be read")?;
    let after = with_rule(&before, rule);
    let parsed = Charter::parse(&after, &charter.source, CharterOrigin::Workspace);
    match parsed.map(|parsed| change_outside_text(charter, &parsed)) {
        Ok(None) => Ok((before, after)),
        Ok(Some(setting)) => Err(format!("would change {setting}")),
        Err(_) => Err("would change parse".into()),
    }
}

/// The text with one more line at the end of its list `Rules:`, which is added when there is none (`charterWithRule`).
pub fn with_rule(text: &str, rule: &str) -> String {
    let line = format!("- {}", js::trim(&re!(r"\s+").replace_all(rule, " ")));
    let body = text.trim_end_matches(js::is_space);
    let Some(heading) = re!(r"(?i)\nRules:\n").find(body) else { return format!("{body}\n\nRules:\n{line}\n") };
    let (head, rest) = body.split_at(heading.end());
    let mut lines: Vec<&str> = rest.split('\n').collect();
    let end = lines.iter().position(|line| !re!(r"^\s*- ").is_match(line)).unwrap_or(lines.len());
    lines.insert(end, &line);
    format!("{head}{}\n", lines.join("\n"))
}

/// The first setting that differs between two versions of a charter; `None` when only the text does (`charterChangeOutsideText`).
pub fn change_outside_text(before: &Charter, after: &Charter) -> Option<&'static str> {
    let same = [
        ("name", before.name == after.name),
        ("role", before.role == after.role),
        ("tier", before.tier == after.tier),
        ("readonly", before.readonly == after.readonly),
        ("model", before.model == after.model),
        ("outputSchema", before.output == after.output),
        ("escalatesTo", before.escalates_to == after.escalates_to),
        ("tools", before.tools == after.tools),
        ("authority", before.authority == after.authority),
        ("forbids", before.forbids == after.forbids),
        ("writeScope", before.write_scope == after.write_scope),
        ("memoryScope", before.memory_scope == after.memory_scope),
        ("budgetDefault", before.budget == after.budget),
        // Only the bench promotes a candidate (ORG-142).
        ("status", before.candidate == after.candidate),
    ];
    same.iter().find(|(_, same)| !same).map(|(name, _)| *name)
}

/// Applies a `charter.change` that the CEO approved (`registerCharterChange`): writes the charter into the workspace. `charters` are those of
/// the workspace. An error means that nothing was written.
pub fn apply_charter_change(files: &OrgFiles, charters: &CharterSet, effect: &DecisionEffect) -> Result<EffectOutcome> {
    let (name, data) = (&effect.target, effect.data.as_ref());
    let content = data.and_then(|data| data.get("content")).filter(|text| !text.is_empty()).context("the proposal carries no charter text")?;
    let current = charters.charters.get(name).with_context(|| format!("no charter {name}"))?;
    if let Some(before) = data.and_then(|data| data.get("before")) {
        ensure!(*before == current.text()?, "{name} changed since the retro; propose it again");
    }
    let next = Charter::parse(content, &current.source, CharterOrigin::Workspace).map_err(|error| anyhow!("the new charter does not parse: {error}"))?;
    if let Some(setting) = change_outside_text(current, &next) {
        bail!("refused: the change would alter {setting}, not only the text");
    }
    let file = files.write_charter(name, content)?;
    Ok(EffectOutcome { message: format!("Charter {name} updated: {}", file.display()), changed: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DecisionEffectKind;
    use knox_util::testing::TempDir;

    fn engineer() -> (Charter, String) {
        let charter = CharterSet::builtin().charters["engineer"].clone();
        let text = charter.text().unwrap();
        (charter, text)
    }

    #[test]
    fn a_rule_goes_to_the_end_of_the_rules() {
        let (charter, text) = engineer();
        let next = with_rule(&text, " Re-read moved\n files after a bounce. ");
        assert!(next.contains("\n- Re-read moved files after a bounce.\n"));
        assert_eq!(next.lines().count(), text.trim_end().lines().count() + 1);
        assert_eq!(change_outside_text(&charter, &Charter::parse(&next, &charter.source, CharterOrigin::Builtin).unwrap()), None);
        let scout = "---\nname: x\nrole: scout\n---\nYou scout.";
        assert_eq!(with_rule(scout, "Be brief."), format!("{scout}\n\nRules:\n- Be brief.\n"));
        assert_eq!(with_rule("a\nrules:\n- one\n\nLast.\n", "two"), "a\nrules:\n- one\n- two\n\nLast.\n");
    }

    #[test]
    fn only_the_text_of_a_charter_can_change() {
        let (_, text) = engineer();
        let apply = |content: &str, before: &str| {
            let dir = TempDir::new("retro");
            let files = OrgFiles::new(dir.path());
            let data = [("content".to_string(), content.to_string()), ("before".into(), before.into())].into_iter().collect();
            let effect = DecisionEffect { kind: DecisionEffectKind::CharterChange, target: "engineer".into(), data: Some(data) };
            let done = apply_charter_change(&files, &CharterSet::builtin(), &effect);
            (done.map(|_| ()).map_err(|error| error.to_string()), files.read_charter("engineer").unwrap())
        };
        let next = with_rule(&text, "Keep diffs small.");
        assert_eq!(apply(&next, &text), (Ok(()), Some(next.clone())));
        assert_eq!(apply(&next, "an older text"), (Err("engineer changed since the retro; propose it again".into()), None));
        for (setting, line) in
            [("readonly", "readonly: true"), ("status", "status: candidate"), ("writeScope", "writeScope: [\"src/**\"]"), ("tier", "tier: low")]
        {
            let widened = re!(r"(?m)^tier: .*\n").replace(&text, "").replacen("\nrole: engineer\n", &format!("\nrole: engineer\n{line}\n"), 1);
            assert_eq!(apply(&widened, &text), (Err(format!("refused: the change would alter {setting}, not only the text")), None));
        }
    }
}
