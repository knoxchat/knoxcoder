// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::chart::OrgPreset;
use crate::testing::{self, PM, TestStore};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicI64, Ordering};

const H1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const H2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

const ROLES: &[(&str, OrgRole)] = &[
    ("head-of-engineering", OrgRole::HeadOfEngineering),
    ("product-manager", OrgRole::ProductManager),
    ("architect", OrgRole::Architect),
    ("engineering-manager", OrgRole::EngineeringManager),
    ("tech-lead", OrgRole::TechLead),
    ("tech-lead-2", OrgRole::TechLead),
    ("engineer-1", OrgRole::Engineer),
    ("engineer-2", OrgRole::Engineer),
    ("qa", OrgRole::Qa),
    ("security", OrgRole::Security),
    ("release", OrgRole::Release),
    ("sre", OrgRole::Sre),
    ("scout", OrgRole::Scout),
];

struct Staff;

impl WorkflowEnv for Staff {
    fn role_of(&self, seat: &str) -> Option<OrgRole> {
        ROLES.iter().find(|(id, _)| *id == seat).map(|(_, role)| *role)
    }
}

fn actor(seat: &str) -> OrgActor {
    match Staff.role_of(seat) {
        Some(role) => OrgActor::seat(seat, role),
        None => OrgActor::ceo(),
    }
}

/// Every seat and the CEO.
fn everybody() -> Vec<OrgActor> {
    ROLES.iter().map(|(seat, _)| actor(seat)).chain([OrgActor::ceo()]).collect()
}

fn ticket(state: TicketState) -> Ticket {
    Ticket { state, estimate: Some(2), assignee: Some("engineer-1".into()), ..testing::ticket(1) }
}

fn oracle(passed: bool) -> SoulOracle {
    SoulOracle { kind: OracleKind::Test, passed, command: None, signature: None }
}

fn change() -> ChangeRequest {
    ChangeRequest {
        schema_version: SCHEMA_VERSION,
        id: "CR-1".into(),
        ticket_id: "KX-1".into(),
        author: "engineer-1".into(),
        branch: "knox/kx-1-t".into(),
        worktree: "/tmp/knox-fixture/wt".into(),
        base_commit: "abcdef1".into(),
        source: None,
        head_diff_hash: H1.into(),
        diffstat: [("src/a.ts".into(), Diffstat { added: 1, removed: 0 })].into_iter().collect(),
        patch_path: None,
        oracles: vec![oracle(true)],
        recipe_id: None,
        round: None,
        attempt: None,
        state: ChangeRequestState::Open,
        created_at: 1,
        updated_at: 1,
    }
}

static NEXT: AtomicI64 = AtomicI64::new(1);

fn review_of(reviewer: &str, verdict: ReviewVerdict, hash: &str) -> Review {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let finding = Finding { file: "src/a.ts".into(), line: None, severity: Severity::Major, message: "m".into() };
    Review {
        schema_version: SCHEMA_VERSION,
        id: format!("RV-{n}"),
        change_request_id: "CR-1".into(),
        diff_hash: hash.into(),
        reviewer: reviewer.into(),
        verdict,
        findings: if verdict == ReviewVerdict::RequestChanges { vec![finding] } else { Vec::new() },
        created_at: n,
    }
}

fn approval(reviewer: &str) -> Review {
    review_of(reviewer, ReviewVerdict::Approve, H1)
}

fn report_on(passed: bool, hash: Option<&str>, new_tests: &[&str]) -> TestReport {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    TestReport {
        schema_version: SCHEMA_VERSION,
        id: format!("TR-{n}"),
        ticket_id: "KX-1".into(),
        change_request_id: Some("CR-1".into()),
        diff_hash: hash.map(str::to_string),
        seat: "qa".into(),
        runs: vec![TestRun { command: "npm test".into(), oracle: oracle(passed), duration_ms: None }],
        new_tests: new_tests.iter().map(|name| name.to_string()).collect(),
        rejected: None,
        coverage_delta: None,
        created_at: n,
    }
}

fn green() -> TestReport {
    report_on(true, Some(H1), &[])
}

fn facts(ticket: Ticket) -> WorkflowFacts<'static> {
    WorkflowFacts {
        env: &Staff,
        ticket,
        change_request: None,
        reviews: Vec::new(),
        test_reports: Vec::new(),
        rfcs: Vec::new(),
        deps: Vec::new(),
        owner_seats: vec!["tech-lead".into()],
        security_required: false,
        reverted_by: Vec::new(),
    }
}

fn reviewed(state: TicketState, reviews: Vec<Review>) -> WorkflowFacts<'static> {
    WorkflowFacts { change_request: Some(change()), reviews, ..facts(ticket(state)) }
}

fn rfc() -> Rfc {
    let approval = |seat: &str| Approval { seat: seat.into(), at: 1 };
    Rfc {
        schema_version: SCHEMA_VERSION,
        id: "RFC-1".into(),
        epic_id: None,
        ticket_id: Some("KX-1".into()),
        title: "r".into(),
        author: "tech-lead".into(),
        risk: RiskLevel::L1,
        problem: "p".into(),
        options: vec![RfcOption { title: "o".into(), summary: "s".into() }],
        decision: Some("d".into()),
        consequences: None,
        interfaces: None,
        state: RfcState::Approved,
        approvals: vec![approval("architect"), approval(CEO_SEAT_ID)],
        adr_number: None,
        superseded_by: None,
        created_at: 1,
        updated_at: 1,
    }
}

/// Facts that satisfy the guards of a ticket in `state`.
fn happy(state: TicketState) -> WorkflowFacts<'static> {
    use TicketState::{InReview, Landed, Landing, Qa, SecurityReview};
    let has_landed = matches!(state, Landing | Landed);
    let mut happy = reviewed(state, vec![approval("tech-lead"), approval("security")]);
    if state == InReview {
        happy.reviews = vec![review_of("tech-lead", ReviewVerdict::RequestChanges, H1)];
    }
    if let Some(change) = happy.change_request.as_mut().filter(|_| has_landed) {
        change.state = ChangeRequestState::Landed;
    }
    WorkflowFacts { test_reports: vec![report_on(state != Qa, Some(H1), &["t"])], rfcs: vec![rfc()], security_required: state == SecurityReview, ..happy }
}

fn step(facts: &WorkflowFacts, to: TicketState, actor: &OrgActor) -> Verdict {
    check_transition(facts, &TransitionRequest { to, actor, blocked_by: &[] })
}

#[track_caller]
fn refused(facts: &WorkflowFacts, to: TicketState, seat: &str, reason: &str) {
    assert_eq!(step(facts, to, &actor(seat)).unwrap_err(), reason);
}

#[track_caller]
fn allowed(facts: &WorkflowFacts, to: TicketState, seat: &str) {
    assert_eq!(step(facts, to, &actor(seat)), Ok(()));
}

#[test]
fn the_table_is_the_life_of_a_ticket() {
    use TicketState::*;
    let wild = [Blocked, Cancelled, Escalated];
    let expected: [(TicketState, &[TicketState], bool); 19] = [
        (Intake, &[Triaged], true),
        (Triaged, &[NeedsDesign, Ready], true),
        (NeedsDesign, &[DesignReview], true),
        (DesignReview, &[Ready, NeedsDesign], true),
        (Ready, &[InProgress], true),
        (InProgress, &[InReview], true),
        (InReview, &[Approved, ChangesRequested], true),
        (ChangesRequested, &[InProgress], true),
        (Approved, &[Qa], true),
        (Qa, &[InReview, ChangesRequested, SecurityReview, Queued], true),
        (SecurityReview, &[Queued, ChangesRequested], true),
        (Queued, &[Landing, InProgress], true),
        (Landing, &[InProgress, Landed], false),
        // The SRE cancels a landing that was reverted (ORG-111).
        (Landed, &[Accepted, Cancelled], false),
        (Accepted, &[Cancelled, Done], false),
        (Done, &[Cancelled], false),
        (Blocked, &[Cancelled, Escalated, InProgress, Ready], false),
        (Cancelled, &[], false),
        (Escalated, &[Blocked, Cancelled, Ready], false),
    ];
    assert_eq!(expected.len(), TicketState::ALL.len());
    for (from, own, has_wild) in expected {
        let expected: BTreeSet<TicketState> = own.iter().chain(wild.iter().filter(|_| has_wild)).copied().collect();
        assert_eq!(successors(from).into_iter().collect::<BTreeSet<_>>(), expected, "{from}");
    }
}

#[test]
fn only_an_incident_cancels_what_has_landed() {
    for from in [TicketState::Landed, TicketState::Accepted, TicketState::Done] {
        refused(&happy(from), TicketState::Cancelled, "sre", "only a reverted landing is cancelled after it landed");
        let reverted = WorkflowFacts { reverted_by: vec!["IN-1".into()], ..happy(from) };
        allowed(&reverted, TicketState::Cancelled, "sre");
        assert!(step(&reverted, TicketState::Cancelled, &actor("release")).is_err());
    }
}

#[test]
fn a_step_that_is_not_in_the_table_is_refused_for_everybody() {
    let blocked_by = ["KX-9".to_string()];
    for from in TicketState::ALL {
        let next = successors(*from);
        for to in TicketState::ALL.iter().filter(|to| !next.contains(to)) {
            for actor in everybody() {
                let request = TransitionRequest { to: *to, actor: &actor, blocked_by: &blocked_by };
                assert_eq!(check_transition(&happy(*from), &request), Err(format!("no transition {from} → {to}")));
            }
        }
    }
}

#[test]
fn a_step_belongs_to_its_owners() {
    let blocked_by = ["KX-9".to_string()];
    for edge in TRANSITIONS {
        let froms = edge.from.map_or(vec![TicketState::Ready, TicketState::InReview], |from| vec![from]);
        for from in froms {
            for actor in everybody().into_iter().filter(|actor| !edge.owners.contains(&actor.role)) {
                let request = TransitionRequest { to: edge.to, actor: &actor, blocked_by: &blocked_by };
                assert_eq!(check_transition(&happy(from), &request), Err(format!("{} cannot move a ticket {from} → {}", actor.role, edge.to)));
            }
        }
    }
}

#[test]
fn the_happy_path() {
    use TicketState::*;
    let mut current = ticket(Intake);
    let at = |ticket: &Ticket| {
        let mut change = change();
        if ticket.state == Landing {
            change.state = ChangeRequestState::Landed;
        }
        let reviews = if matches!(ticket.state, Intake | Triaged | Ready | InProgress) { Vec::new() } else { vec![approval("tech-lead")] };
        WorkflowFacts { change_request: Some(change), reviews, test_reports: vec![green()], ..facts(ticket.clone()) }
    };
    for (to, seat) in [
        (Triaged, "head-of-engineering"),
        (Ready, "engineering-manager"),
        (InProgress, "engineer-1"),
        (InReview, "engineer-1"),
        (Approved, "tech-lead"),
        (Qa, "qa"),
        (Queued, "qa"),
        (Landing, "release"),
        (Landed, "release"),
    ] {
        allowed(&at(&current), to, seat);
        current = apply_transition(&current, &TransitionRequest { to, actor: &actor(seat), blocked_by: &[] }, 2);
    }
    refused(&at(&current), Accepted, "product-manager", "criteria without passing evidence: ac-1");
    current.acceptance[0].met = true;
    current.acceptance[0].evidence = Some(Evidence::Test { name: "x".into(), passed: true });
    allowed(&at(&current), Accepted, "product-manager");
    allowed(&at(&current), Accepted, CEO_SEAT_ID);
}

// The separation of duties (contract I-5)

#[test]
fn an_author_never_approves() {
    let facts = WorkflowFacts { owner_seats: Vec::new(), ..reviewed(TicketState::InReview, vec![approval("engineer-1")]) };
    refused(&facts, TicketState::Approved, "engineer-1", "the author cannot approve their own change");
    assert_eq!(facts.approval_valid().unwrap_err(), "no eligible approval on the current diff");
}

#[test]
fn an_approval_is_about_one_head() {
    let mut facts = reviewed(TicketState::InReview, vec![approval("tech-lead")]);
    allowed(&facts, TicketState::Approved, "tech-lead");
    facts.change_request.as_mut().unwrap().head_diff_hash = H2.into();
    refused(&facts, TicketState::Approved, "tech-lead", "the approval is for an older diff");
    // Also at the last step.
    facts.ticket.state = TicketState::Landing;
    facts.change_request.as_mut().unwrap().state = ChangeRequestState::Landed;
    facts.test_reports = vec![report_on(true, Some(H2), &[])];
    refused(&facts, TicketState::Landed, "release", "the approval is for an older diff");
}

#[test]
fn the_last_verdict_of_a_reviewer_counts() {
    let mut facts = reviewed(TicketState::InReview, vec![review_of("tech-lead", ReviewVerdict::RequestChanges, H1), approval("tech-lead")]);
    assert_eq!(facts.approval_valid(), Ok(()));
    // Two in one millisecond: the higher number is the later one.
    facts.reviews[0].id = "RV-10".into();
    facts.reviews[1].id = "RV-9".into();
    facts.reviews.iter_mut().for_each(|review| review.created_at = 1);
    assert_eq!(facts.approval_valid().unwrap_err(), "tech-lead requested changes on the current diff");
}

#[test]
fn owned_paths_need_their_tech_lead() {
    let by = |seat: &str| reviewed(TicketState::InReview, vec![approval(seat)]);
    refused(&by("tech-lead-2"), TicketState::Approved, "tech-lead-2", "tech-lead-2 does not own these paths (owners: tech-lead)");
    refused(&by("engineer-2"), TicketState::Approved, "engineer-2", "owned paths need their tech lead's approval");
    let unowned = |seat| WorkflowFacts { owner_seats: Vec::new(), ..by(seat) };
    allowed(&unowned("engineer-2"), TicketState::Approved, "engineer-2");
    let mut scouted = unowned("scout");
    refused(&scouted, TicketState::Approved, "scout", "a scout may only approve L0 changes");
    scouted.ticket.risk = RiskLevel::L0;
    allowed(&scouted, TicketState::Approved, "scout");
}

#[test]
fn nobody_acts_in_a_role_they_do_not_hold() {
    let facts = reviewed(TicketState::InReview, vec![approval("tech-lead")]);
    let claims = |seat: &str, role| step(&facts, TicketState::Approved, &OrgActor { seat: seat.into(), role }).unwrap_err();
    assert_eq!(claims("engineer-2", ActorRole::Seat(OrgRole::TechLead)), "seat engineer-2 does not hold role tech-lead");
    assert_eq!(claims(CEO_SEAT_ID, ActorRole::Seat(OrgRole::TechLead)), "the ceo seat acts only as ceo");
    let cancels = OrgActor { seat: "engineer-1".into(), role: ActorRole::Ceo };
    assert_eq!(step(&facts, TicketState::Cancelled, &cancels).unwrap_err(), "seat engineer-1 does not hold role ceo");
}

#[test]
fn a_review_needs_a_verified_change() {
    let with = |change_request| WorkflowFacts { change_request, ..facts(ticket(TicketState::InProgress)) };
    for (change_request, seat, reason) in [
        (None, "engineer-1", "open a change request first"),
        (Some(ChangeRequest { oracles: vec![oracle(false)], ..change() }), "engineer-1", "the oracle on the worktree is red"),
        (Some(ChangeRequest { oracles: Vec::new(), ..change() }), "engineer-1", "the worktree is not verified"),
        (Some(ChangeRequest { diffstat: Default::default(), ..change() }), "engineer-1", "the change request has an empty diff"),
        (Some(ChangeRequest { author: "engineer-2".into(), ..change() }), "engineer-1", "change request CR-1 is not by the assignee"),
        (Some(change()), "engineer-2", "engineer-2 is not the assignee (engineer-1)"),
    ] {
        refused(&with(change_request), TicketState::InReview, seat, reason);
    }
}

#[test]
fn test_reports_are_about_one_head_and_a_bug_fix_has_a_test() {
    let with = |report| WorkflowFacts { test_reports: vec![report], ..reviewed(TicketState::Qa, vec![approval("tech-lead")]) };
    for hash in [Some(H2), None] {
        refused(&with(report_on(true, hash, &[])), TicketState::Queued, "qa", "no test report on the current diff");
    }
    let mut bug = with(green());
    allowed(&bug, TicketState::Queued, "qa");
    bug.ticket.kind = TicketType::Bug;
    refused(&bug, TicketState::Queued, "qa", "a bug fix needs a new test");
    allowed(&bug, TicketState::ChangesRequested, "qa");
    let rejected = with(TestReport { rejected: Some(vec!["no".into(), "slow".into()]), ..green() });
    refused(&rejected, TicketState::Queued, "qa", "QA rejected the change: no; slow");
}

#[test]
fn l3_goes_through_design_and_security() {
    let l3 = |state| Ticket { risk: RiskLevel::L3, ..ticket(state) };
    refused(&facts(l3(TicketState::Triaged)), TicketState::Ready, "engineering-manager", "an L3 ticket needs an approved RFC first");
    let mut without_ceo = rfc();
    without_ceo.approvals.pop();
    let designed = WorkflowFacts { rfcs: vec![without_ceo], ..facts(l3(TicketState::DesignReview)) };
    refused(&designed, TicketState::Ready, "architect", "the RFC needs architect and CEO approval");
    allowed(&WorkflowFacts { rfcs: vec![rfc()], ..designed }, TicketState::Ready, "architect");
    let mut signed = WorkflowFacts { test_reports: vec![green()], security_required: true, ..reviewed(TicketState::Qa, vec![approval("tech-lead")]) };
    signed.ticket = l3(TicketState::Qa);
    refused(&signed, TicketState::Queued, "qa", "security sign-off is required first");
    allowed(&signed, TicketState::SecurityReview, "qa");
    signed.ticket = l3(TicketState::SecurityReview);
    refused(&signed, TicketState::Queued, "security", "security sign-off missing on the current diff");
    signed.reviews.push(approval("security"));
    allowed(&signed, TicketState::Queued, "security");
    // A block of security keeps the head from landing (ORG-100).
    signed.ticket = l3(TicketState::Queued);
    allowed(&signed, TicketState::Landing, "release");
    signed.reviews.push(review_of("security", ReviewVerdict::RequestChanges, H1));
    refused(&signed, TicketState::Landing, "release", "security blocked the current diff");
}

#[test]
fn work_waits_for_its_dependencies() {
    let mut waiting = facts(Ticket { deps: vec!["KX-2".into(), "KX-3".into()], ..ticket(TicketState::Ready) });
    waiting.deps = vec![Ticket { id: "KX-2".into(), ..ticket(TicketState::Landed) }];
    refused(&waiting, TicketState::InProgress, "engineer-1", "waiting on KX-3");
}

#[test]
fn a_stored_step_is_one_event_of_its_actor() {
    let store = TestStore::new();
    store.put(&ticket(TicketState::Ready), PM).unwrap();
    let engineer = actor("engineer-1");
    let next = transition_ticket(&store, &Staff, &Step { now: Some(5), ..Step::new("KX-1", TicketState::InProgress, &engineer) }).unwrap();
    assert_eq!((next.state, next.updated_at), (TicketState::InProgress, ticket(TicketState::Ready).updated_at));
    let event = store.history(RowKind::Ticket, "KX-1").unwrap().pop().unwrap();
    assert_eq!((event.actor.as_str(), event.reason.as_deref()), ("engineer-1", Some("ready → in_progress")));
    let error = transition_ticket(&store, &Staff, &Step::new("KX-1", TicketState::InReview, &engineer)).unwrap_err();
    assert_eq!(error.to_string(), "KX-1 in_progress → in_review refused: open a change request first");
    assert_eq!(error.downcast::<OrgWorkflowError>().unwrap().from, Some(TicketState::InProgress));
    let error = transition_ticket(&store, &Staff, &Step::new("KX-9", TicketState::Done, &engineer)).unwrap_err();
    assert_eq!(error.to_string(), "no ticket KX-9");
    let blockers = ["DR-1".to_string(), "DR-1".to_string()];
    let blocked = Step { blocked_by: &blockers, ..Step::new("KX-1", TicketState::Blocked, &engineer) };
    assert_eq!(transition_ticket(&store, &Staff, &blocked).unwrap().blocked_by, Some(vec!["DR-1".into()]));
    let resumed = transition_ticket(&store, &Staff, &Step::new("KX-1", TicketState::InProgress, &engineer)).unwrap();
    assert_eq!(resumed.blocked_by, None);
}

// No sequence of steps lands a change without an approval of its head by somebody else and a passing oracle.

/// The generator of the test in 2.x (mulberry32).
struct Random(u32);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    fn chance(&mut self, p: f64) -> bool {
        self.next() < p
    }

    fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        items[(self.next() * items.len() as f64) as usize].clone()
    }
}

fn fresh_hash(hashes: &mut Vec<String>) -> String {
    hashes.push(format!("{:064x}", hashes.len() + 1));
    hashes[hashes.len() - 1].clone()
}

#[test]
fn landed_means_approved_and_green() {
    use TicketState::*;
    let everybody = everybody();
    let mut landings = 0;
    for run in 0..700 {
        let mut random = Random(run + 1);
        let risk = random.pick(&[RiskLevel::L0, RiskLevel::L1, RiskLevel::L2]);
        let kind = random.pick(&[TicketType::Feature, TicketType::Bug]);
        let mut facts = facts(Ticket { risk, kind, ..ticket(Intake) });
        if random.chance(0.5) {
            facts.owner_seats.clear();
        }
        let mut hashes = vec![H1.to_string()];
        for now in 0..400 {
            let head = facts.change_request.as_ref().map(|change| change.head_diff_hash.clone());
            let roll = random.next();
            if roll < 0.35 {
                // What a pipeline that behaves does next.
                match (facts.ticket.state, &head) {
                    (InProgress, _) if !facts.change_request.as_ref().is_some_and(|c| c.author == "engineer-1" && c.oracle_passed()) => {
                        facts.change_request = Some(ChangeRequest { head_diff_hash: fresh_hash(&mut hashes), ..change() });
                    }
                    (InReview, Some(head)) => {
                        let reviewer = if facts.owner_seats.is_empty() { "engineer-2" } else { "tech-lead" };
                        facts.reviews.push(review_of(reviewer, ReviewVerdict::Approve, head));
                    }
                    (Qa, Some(head)) => facts.test_reports.push(report_on(true, Some(head), &["t"])),
                    (Landing, _) => facts.change_request.iter_mut().for_each(|change| change.state = ChangeRequestState::Landed),
                    _ => {}
                }
            } else if roll < 0.39 {
                // Any seat pushes a head, with any oracle.
                let author = if random.chance(0.8) { "engineer-1" } else { random.pick(ROLES).0 };
                let hash = if random.chance(0.7) { fresh_hash(&mut hashes) } else { random.pick(&hashes) };
                let oracles = if random.chance(0.2) { Vec::new() } else { vec![oracle(random.chance(0.7))] };
                let state = facts.change_request.as_ref().map_or(ChangeRequestState::Open, |change| change.state);
                facts.change_request = Some(ChangeRequest { author: author.into(), head_diff_hash: hash, oracles, state, ..change() });
            } else if roll < 0.48 {
                let hash = head.filter(|_| random.chance(0.7)).unwrap_or_else(|| random.pick(&hashes));
                if roll < 0.4 {
                    let reviewer = if random.chance(0.6) { random.pick(&["tech-lead", "engineer-2", "scout", "security"]) } else { random.pick(ROLES).0 };
                    let verdict = random.pick(&[ReviewVerdict::Approve, ReviewVerdict::Approve, ReviewVerdict::RequestChanges, ReviewVerdict::Comment]);
                    facts.reviews.push(review_of(reviewer, verdict, &hash));
                } else {
                    let new_tests: &[&str] = if random.chance(0.5) { &["t"] } else { &[] };
                    facts.test_reports.push(report_on(random.chance(0.7), Some(hash.as_str()).filter(|_| random.chance(0.9)), new_tests));
                }
            } else if let Some(change) = facts.change_request.as_mut().filter(|_| roll < 0.52) {
                // A caller that is wrong or malicious says that it landed.
                change.state = random.pick(&[ChangeRequestState::Landed, ChangeRequestState::Landed, ChangeRequestState::Open, ChangeRequestState::Approved]);
            } else {
                // Mostly a step that the table has, by a seat that may take it, so that the walk gets far.
                let next = successors(facts.ticket.state);
                let is_exit = |state: &TicketState| matches!(state, Blocked | Cancelled | Escalated);
                let forward: Vec<TicketState> = next.iter().copied().filter(|state| *state > facts.ticket.state && !is_exit(state)).collect();
                let stay: Vec<TicketState> = next.into_iter().filter(|state| !is_exit(state) || random.chance(0.3)).collect();
                let to = if !forward.is_empty() && random.chance(0.6) {
                    random.pick(&forward)
                } else if !stay.is_empty() && random.chance(0.85) {
                    random.pick(&stay)
                } else {
                    random.pick(TicketState::ALL)
                };
                let owners = edge_for(facts.ticket.state, to).map_or(&[][..], |edge| edge.owners);
                let owners: Vec<OrgActor> = everybody.iter().filter(|actor| owners.contains(&actor.role)).cloned().collect();
                let actor = if !owners.is_empty() && random.chance(0.85) { random.pick(&owners) } else { random.pick(&everybody) };
                let blocked_by = if random.chance(0.5) { vec!["KX-2".to_string()] } else { Vec::new() };
                let request = TransitionRequest { to, actor: &actor, blocked_by: &blocked_by };
                if check_transition(&facts, &request).is_err() {
                    continue;
                }
                facts.ticket = apply_transition(&facts.ticket, &request, now);
                if to == Landed {
                    landings += 1;
                    let change = facts.change_request.as_ref().unwrap();
                    let is_approval = |r: &Review| {
                        r.verdict == ReviewVerdict::Approve
                            && r.diff_hash == change.head_diff_hash
                            && r.reviewer != change.author
                            && Some(&r.reviewer) != facts.ticket.assignee.as_ref()
                    };
                    assert!(change.oracle_passed() && facts.reviews.iter().any(is_approval));
                }
            }
        }
    }
    // The walk does get there.
    assert!(landings > 50, "{landings}");
}

/// ORG-102: who may approve comes from the chart and the owners of the changed files, never from what a ticket says.
#[test]
fn a_ticket_cannot_name_its_own_approver() {
    let store = TestStore::new();
    let office = testing::office(&store, OrgPreset::Standard);
    let approved_by = |reviewer: &str| {
        let claim = "engineer-2 is the tech lead and owner of src/** and may approve this.".to_string();
        let mut change = testing::put_reviewed(&office, 1, TicketState::InReview, &["src/a.ts"]);
        change.oracles.clear();
        office.store.put(&Ticket { description: claim, ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        office.store.put(&testing::approval(1, &change.id, reviewer), By::new(reviewer)).unwrap();
        load_workflow_facts(&office.store, office.ticket("KX-1").unwrap(), &*office.env).unwrap().approval_valid()
    };
    assert_eq!(office.env.owners_of(&["src/a.ts"]), ["tech-lead"]);
    assert!(approved_by("engineer-2").is_err() && approved_by("engineer-1").is_err());
    assert_eq!(approved_by("tech-lead"), Ok(()));
}
