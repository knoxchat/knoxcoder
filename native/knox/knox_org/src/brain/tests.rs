// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The knowledge of the Department on a real Brain with its default settings, and no chat open.

use super::*;
use crate::crew::Crew;
use crate::landing::{LandingRecord, LandingStatus, RecipeStep, WorkSteps};
use crate::memory::filed_in;
use crate::outputs::{MemoryEntries, MemoryEntry, MemoryKind, SeatOutput};
use crate::recipes::{playbook_for, promote_skill, propose_skill, team_skills};
use crate::rituals::librarian::{Lessons, Trigger};
use crate::store::By;
use crate::testing::project::editor_of;
use crate::testing::{PM, Seats, TestDepartment, crew_of, memo, session_row, strings, ticket};
use crate::types::*;
use crate::work::{landing_reverted, reconcile};
use knox_brain::memory::NewMessage;
use knox_brain::retrieval::fusion;
use knox_brain::store::{attribution, episodic, semantic};
use knox_brain::types::{MemoryKind as Kind, SemanticMemory};
use knox_config::team_bundle;
use knox_util::testing::TempDir;

const FOLDER: &str = "file:///tmp/knox-fixture/app-a";
const OTHER: &str = "file:///tmp/knox-fixture/app-b";
const SHARED: &str = "src/shared.ts";
const BASE: &str = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n";

struct World {
    test: TestDepartment,
    memory: Memory,
    seats: Arc<Seats>,
    folder: TempDir,
}

impl World {
    async fn new() -> Self {
        let mut test = TestDepartment::new();
        let folder = TempDir::new("org-brain");
        let memory = Memory::new(Arc::new(Brain::new(folder.path().join("brain.sqlite"))));
        let root = folder.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let editor: Arc<dyn Ide> = editor_of(&root).await;
        test.tree.set(SHARED, Some(BASE));
        test.department.memory = Some(Arc::new(BrainMemory::new(memory.clone(), FOLDER, Vec::new())));
        test.department.recipes = Some(Arc::new(BrainRecipes::new(memory.brain().clone(), FOLDER, editor, root)));
        Self { test, memory, seats: Arc::default(), folder }
    }

    fn port(&self) -> &dyn OrgMemory {
        self.test.memory.as_deref().unwrap()
    }

    fn recipes(&self) -> &dyn OrgRecipes {
        self.test.recipes.as_deref().unwrap()
    }

    fn crew(&self) -> Crew {
        crew_of(&self.test, self.seats.clone())
    }

    /// Lands a ticket that writes these files.
    async fn land(&self, n: i64, files: &[(&str, &str)]) -> LandingRecord {
        self.test.queued(Ticket { title: format!("Raise the zorblax retry ceiling {n}"), ..ticket(n) }, files).await;
        assert!(self.test.land_all(&[n]).await[0].is_landed());
        self.record(n)
    }

    /// A ticket that changes a line of the shared file.
    async fn land_line(&self, n: i64, old: &str, new: &str) -> LandingRecord {
        let text = self.test.tree.get(SHARED).unwrap().replace(old, new);
        self.land(n, &[(SHARED, &text)]).await
    }

    fn record(&self, n: i64) -> LandingRecord {
        let id = format!("KX-{n}");
        self.test.site(None).unwrap().landings().all().into_iter().find(|record| record.ticket_id == id).unwrap()
    }

    fn fact(&self, id: &str) -> SemanticMemory {
        semantic::get(&self.memory.brain().db().unwrap(), id.parse().unwrap()).unwrap().unwrap()
    }

    /// How often it helped, and how often it did not.
    fn uses(&self, id: &str) -> (f64, f64) {
        let db = self.memory.brain().db().unwrap();
        db.row("SELECT helpful_count + 0.0, unhelpful_count + 0.0 FROM brain_semantic WHERE id = ?", [id]).unwrap().unwrap()
    }

    fn run(&self, sql: &str) {
        self.memory.brain().db().unwrap().run(sql, []).unwrap();
    }

    fn recalled(&self, query: &str) -> Vec<String> {
        let mut found: Vec<String> = self.port().recall(query, &["file:src/shared.ts".into()], 10).unwrap().into_iter().map(|hit| hit.id).collect();
        found.sort();
        found
    }

    async fn file(&self, n: i64, entries: Vec<MemoryEntry>) -> Vec<String> {
        self.seats.answers.lock().push_back(SeatOutput::MemoryEntries(MemoryEntries { entries }));
        let filed = self.crew().file_lessons(Lessons::of(&format!("KX-{n}"), Trigger::Landed)).await.unwrap();
        filed.stored.into_iter().map(|stored| stored.memory.id).collect()
    }

    /// Lands the first ticket, and files where the ceiling is and what the review taught.
    async fn land_with_knowledge(&self) -> (String, String) {
        let record = self.land_line(1, "line4", "BUG").await;
        let finding = Finding { file: SHARED.into(), line: None, severity: Severity::Major, message: "strict mode".into() };
        let review = self.test.store.all::<Review>().unwrap().remove(0);
        let review = Review { verdict: ReviewVerdict::RequestChanges, findings: vec![finding], ..review };
        self.test.store.put(&Review { id: "RV-90".into(), ..review }, By::new("tech-lead")).unwrap();
        let state = entry("The zorblax retry ceiling lives in src/shared.ts on line four", &record.cr_id, MemoryKind::State);
        let lesson = entry("Changing the zorblax ceiling without strict mode hides failures in review", "RV-90", MemoryKind::Lesson);
        let mut filed = self.file(1, vec![state, lesson]).await;
        assert_eq!(filed.len(), 2);
        let lesson = filed.pop().unwrap();
        (filed.pop().unwrap(), lesson)
    }
}

fn entry(text: &str, cites: &str, kind: MemoryKind) -> MemoryEntry {
    MemoryEntry { scope: "file:src/shared.ts".into(), text: text.into(), cites: strings(&[cites]), kind: Some(kind), supersedes: None }
}

fn lesson() -> NewMemory {
    NewMemory {
        title: "Retrying the invoice POST double-charges".into(),
        content: "Retrying the zorblax invoice POST double-charges the customer because the endpoint is not idempotent.\n\nSources: KX-4, CR-2".into(),
        scopes: strings(&["file:src/invoice.ts", "ticket:KX-4"]),
        category: Some("error_fix".into()),
    }
}

fn ask(port: &dyn OrgMemory, query: &str, scope: &str) -> Vec<MemoryHit> {
    port.recall(query, &[scope.into()], 6).unwrap()
}

const RETRY: &str = "zorblax invoice retry";
const INVOICE: &str = "file:src/invoice.ts";

/// ORG-182.
#[tokio::test]
async fn facts_stay_in_the_project_and_the_chat_is_left_alone() {
    let world = World::new().await;
    let (port, other) = (world.port(), BrainMemory::new(world.memory.clone(), OTHER, Vec::new()));
    let id = port.write(&lesson()).unwrap().unwrap();
    // As the next run sees it.
    let again = BrainMemory::new(world.memory.clone(), FOLDER, Vec::new());
    let hits = ask(&again, RETRY, INVOICE);
    assert_eq!((hits.len(), hits[0].id.as_str(), hits[0].in_scope), (1, id.as_str(), true));
    assert_eq!(world.memory.active_session(), None);
    assert_eq!(port.write(&NewMemory { content: "Let me look at it.".into(), ..lesson() }).unwrap(), None);

    assert!(ask(&other, RETRY, INVOICE).is_empty());
    assert!(ask(&other, "nothing in common", "ticket:KX-4").is_empty());
    world.memory.set_config("memory_scope", "global").unwrap();
    assert!(ask(&other, RETRY, "ticket:KX-4").iter().all(|hit| !hit.in_scope));
    assert!(ask(&other, "qqqunrelated", "ticket:KX-4").is_empty());
    world.memory.set_config("memory_scope", "project").unwrap();

    // A chat of the same folder shares its facts.
    world.memory.open_session("chat-1", "Chat", FOLDER).unwrap();
    let currency = StoreInput {
        category: SemanticCategory::Decision,
        title: "Zorblax invoice currency".into(),
        content: "The zorblax invoice retry currency is always EUR cents".into(),
        session_id: Some("chat-1".into()),
        ..StoreInput::default()
    };
    world.memory.store(&currency).unwrap();
    assert!(ask(port, RETRY, INVOICE).iter().any(|hit| hit.title == "Zorblax invoice currency"));
    assert_eq!(world.memory.active_session().as_deref(), Some("chat-1"));
}

#[tokio::test]
async fn the_session_comes_back_after_a_wipe() {
    let world = World::new().await;
    world.port().write(&lesson()).unwrap();
    world.run("DELETE FROM brain_sessions");
    let second = NewMemory { title: "Second".into(), content: "The zorblax invoice retry budget is three attempts per hour per customer.".into(), ..lesson() };
    world.port().write(&second).unwrap();
    assert!(!ask(world.port(), "zorblax invoice retry budget", INVOICE).is_empty());
}

#[tokio::test]
async fn facts_of_older_runs_are_adopted_when_a_memo_names_them() {
    let world = World::new().await;
    let store = |title: &str, content: &str, scope: &str| {
        let fact = StoreInput { title: title.into(), content: content.into(), scopes: strings(&["file:src/invoice.ts", scope]), ..StoreInput::default() };
        world.memory.store(&fact).unwrap().id
    };
    let named = store(&lesson().title, &lesson().content, "ticket:KX-4");
    let stray = store("Stray zorblax", "A zorblax invoice retry note nobody filed for a ticket", "ticket:KX-9");
    assert!(ask(world.port(), RETRY, INVOICE).is_empty());

    let filed = |ticket: &str, id: i64| Memo {
        links: strings(&[ticket]),
        ..memo(1, "engineering-manager", &format!("Knowledge filed from {ticket} (landed)"), &format!("- memory {id} [project] text ({ticket})"))
    };
    let filed = filed_in(&[filed("KX-4", named), filed("KX-5", stray)]);
    let port = BrainMemory::new(world.memory.clone(), FOLDER, filed);
    let ids: Vec<String> = ask(&port, RETRY, INVOICE).into_iter().map(|hit| hit.id).collect();
    assert_eq!(ids, [named.to_string()]);
    let session = |id: i64| world.fact(&id.to_string()).source_session_id;
    assert_eq!((session(named), session(stray)), (Some(session_id(FOLDER)), None));
}

/// Why an undo closes facts one by one: a rewind of the Brain takes back what other projects learned since.
#[tokio::test]
async fn a_rewind_of_the_brain_forgets_other_projects() {
    let world = World::new().await;
    let other = BrainMemory::new(world.memory.clone(), OTHER, Vec::new());
    let checkpoint = world.memory.create_checkpoint("landing in the first project", Some("cp_1"), false).unwrap();
    other.write(&lesson()).unwrap();
    world.memory.roll_back(checkpoint.id).await.unwrap();
    assert!(ask(&other, RETRY, INVOICE).is_empty());
}

/// ORG-183.
#[tokio::test]
async fn the_words_of_a_ticket_find_its_landing() {
    let world = World::new().await;
    let record = world.land_line(1, "line4", "BUG").await;
    let work = record.work.unwrap();
    assert_eq!((work.author.as_str(), work.status), ("engineer-1", LandingStatus::Live));
    assert_eq!((work.steps.indexed, work.steps.credited, work.steps.recipe), (Some(true), Some(true), Some(RecipeStep::Done)));

    let db = world.memory.brain().db().unwrap();
    let scope = project::scope_of(&db, Some(&session_id(FOLDER)), None).unwrap();
    let search = fusion::Search { scope, limit: Some(5), ..fusion::Search::new("which ticket raised the zorblax retry ceiling") };
    let found = fusion::search(&db, &search, None).unwrap().hits;
    let leaf = found.iter().find_map(|hit| if let fusion::Memory::Episodic(turn) = &hit.memory { Some(&turn.content) } else { None }).unwrap();
    assert!(leaf.contains("KX-1") && !leaf.contains("BUG"), "{leaf}");
    let leaves = |id: &str| db.count("SELECT COUNT(*) FROM brain_episodic WHERE content LIKE ?", [format!("checkpoint_id={id}%")]).unwrap();
    assert_eq!(leaves(&record.checkpoint_id), 1);
    drop(db);

    // The checkpoint itself had an entry already, from a time with no chat open.
    let known = Checkpoint { workspace_checkpoint_id: "cp-77".into(), label: Some("land CR-7".into()), files: strings(&["src/a.ts"]), ..Checkpoint::default() };
    Journal::new(|_| false).index_checkpoint(world.memory.brain(), &known, None).unwrap();
    world.port().index_landing("cp-77", "KX-7 Quicken the frobnicator", &strings(&["src/a.ts"])).unwrap();
    let leaf = episodic::checkpoint_leaf(&world.memory.brain().db().unwrap(), "cp-77").unwrap().unwrap();
    assert!(leaf.session_id == session_id(FOLDER) && leaf.content.contains("KX-7 Quicken the frobnicator"), "{leaf:?}");
}

/// ORG-184: once for a landing, not again when its steps run again, and not after a revert.
#[tokio::test]
async fn a_landing_credits_what_its_author_cited() {
    let world = World::new().await;
    let write = |title: &str, content: &str| {
        world.port().write(&NewMemory { title: title.into(), content: content.into(), scopes: strings(&["project"]), category: None }).unwrap().unwrap()
    };
    let used = write("Zorblax retries", "The zorblax retry ceiling is read from shared.ts once per process.");
    let shown = write("Quux logging", "Quux logging is configured per worker and never at startup time.");
    let session = |n: i64, ticket: &str, injected: &[&str], cited: &[&str]| {
        let memory = Some(LedgerMemory { injected: strings(injected), cited: strings(cited) });
        world.test.store.put(&LedgerEntry { memory, ..session_row(n, "engineer-1", Some(ticket), 1) }, By::new("engineer-1")).unwrap();
    };
    session(1, "KX-1", &[&used, &shown], &[&used]);
    session(2, "KX-2", &[&shown], &[&shown]);
    let record = world.land_line(1, "line4", "BUG").await;
    let omega = 0.1;
    assert_eq!((world.uses(&used), world.uses(&shown)), ((1.0, 0.0), (0.0, omega)));

    let site = world.test.site(None).unwrap();
    site.landings().update(&record, |record| record.work.as_mut().unwrap().steps = WorkSteps::default()).unwrap();
    reconcile(&world.test).await;
    assert_eq!((world.uses(&used), world.uses(&shown)), ((1.0, 0.0), (0.0, omega)));

    landing_reverted(&world.test, &record.cr_id, "reverted by IN-1");
    reconcile(&world.test).await;
    assert_eq!(world.uses(&used), (0.0, 0.0));

    for _ in 0..2 {
        world.port().mark_harmful(&record.cr_id, &strings(&[&used, "made-up"])).unwrap();
    }
    assert_eq!((world.uses(&used), world.uses(&shown)), ((0.0, 1.0), (0.0, omega)));
    let rows = attribution::of_turn(&world.memory.brain().db().unwrap(), &format!("{}:{}", session_id(FOLDER), record.cr_id)).unwrap();
    assert_eq!(rows.iter().map(|row| (row.mem_id.as_str(), row.cited, row.helpful)).collect::<Vec<_>>(), [(used.as_str(), true, None), (&shown, false, None)]);
}

/// Contract I-13 and ORG-185.
#[tokio::test]
async fn what_is_true_of_the_code_follows_the_tree() {
    let world = World::new().await;
    let (state, lesson) = world.land_with_knowledge().await;
    let both = || {
        let mut both = vec![state.clone(), lesson.clone()];
        both.sort();
        both
    };
    assert_eq!(world.recalled("zorblax ceiling"), both());
    // The user restores a checkpoint from before, and then the one after.
    let after = world.test.tree.get(SHARED).unwrap();
    world.test.tree.set(SHARED, Some(BASE));
    assert_eq!(reconcile(&world.test).await.off_tree, ["CR-1"]);
    assert_eq!(world.recalled("zorblax ceiling"), [lesson.clone()]);
    assert_eq!(world.test.tree.get(SHARED).as_deref(), Some(BASE));
    world.test.tree.set(SHARED, Some(&after));
    assert_eq!(reconcile(&world.test).await.back_on_tree, ["CR-1"]);
    assert_eq!(world.recalled("zorblax ceiling"), both());

    // What something else closed stays closed.
    world.run(&format!("UPDATE brain_semantic SET valid_to = '2020-01-01 00:00:00', closed_at = '2020-01-01 00:00:00' WHERE id = {state}"));
    for text in [BASE, &after] {
        world.test.tree.set(SHARED, Some(text));
        reconcile(&world.test).await;
    }
    assert_eq!(world.fact(&state).valid_to.as_deref(), Some("2020-01-01 00:00:00"));

    // A Brain that went back to an older state is brought in line again.
    landing_reverted(&world.test, "CR-1", "reverted by IN-1");
    world.run(&format!("UPDATE brain_semantic SET valid_to = NULL, closed_at = NULL WHERE id = {state}"));
    reconcile(&world.test).await;
    assert!(world.fact(&state).valid_to.is_some() && world.fact(&lesson).valid_to.is_none());
}

#[tokio::test]
async fn an_undo_closes_only_what_the_department_filed() {
    let world = World::new().await;
    let (state, _) = world.land_with_knowledge().await;
    let set = |change: &str| world.run(&format!("UPDATE brain_semantic SET {change} WHERE id = {state}"));
    let undo = || world.port().close_state(&strings(&[&state]), &strings(&["KX-1"]), "r").unwrap().len();
    set("src = 'user'");
    assert_eq!(undo(), 0);
    world.memory.open_session("chat-1", "Chat", FOLDER).unwrap();
    world.memory.record_message(&NewMessage::new("chat-1", "user", "hello")).unwrap();
    set("src = 'assistant', source_session_id = 'chat-1'");
    assert_eq!(undo(), 0);
    set(&format!("source_session_id = '{}'", session_id(FOLDER)));
    scope_tags::add(&world.memory.brain().db().unwrap(), Kind::Semantic, state.parse().unwrap(), &["ticket:KX-7"]).unwrap();
    assert_eq!(undo(), 0);
    assert!(world.fact(&state).valid_to.is_none());
}

#[tokio::test]
async fn a_replaced_fact_is_true_again_when_the_later_landing_goes() {
    let world = World::new().await;
    let (state, _) = world.land_with_knowledge().await;
    let second = world.land_line(2, "line7", "seven").await;
    let moved = entry("The zorblax retry ceiling moved to src/shared.ts line seven", &second.cr_id, MemoryKind::State);
    let filed = world.file(2, vec![MemoryEntry { supersedes: Some(format!("[mem:semantic:{state}]")), ..moved }]).await;
    let asked = world.seats.asked.lock().last().unwrap().sections.clone();
    let offered = asked.iter().find(|section| section.title == "Earlier facts about these files").unwrap();
    assert!(offered.body.contains(&format!("[mem:semantic:{state}]")), "{}", offered.body);
    let found = world.recalled("zorblax retry ceiling");
    assert!(!found.contains(&state) && found.contains(&filed[0]), "{found:?}");

    world.test.tree.set(SHARED, Some(&world.test.tree.get(SHARED).unwrap().replace("seven", "line7")));
    reconcile(&world.test).await;
    let found = world.recalled("zorblax retry ceiling");
    assert!(found.contains(&state) && !found.contains(&filed[0]), "{found:?}");
    let audited = "SELECT COUNT(*) FROM brain_audit_log WHERE action IN ('org_close', 'org_supersede', 'org_unsupersede')";
    assert_eq!(world.memory.brain().db().unwrap().count(audited, []).unwrap(), 3);
}

/// ORG-186.
#[tokio::test]
async fn a_landing_becomes_a_recipe_with_its_bytes() {
    let world = World::new().await;
    let record = world.land_line(1, "line4", "BUG").await;
    let used = record.work.as_ref().unwrap().recipe.clone().unwrap();
    assert_eq!(used.how, RecipeOrigin::Captured);
    let recipe = world.recipes().get(&used.id).unwrap().unwrap();
    let step = &recipe.steps[0];
    assert_eq!((recipe.status, recipe.oracle.as_ref().unwrap().command.as_deref()), (Status::Candidate, Some("npm test")));
    assert_eq!((recipe.steps.len(), step.path.as_deref(), step.checkpoint_id.as_ref()), (1, Some(SHARED), Some(&record.checkpoint_id)));
    let bytes = world.recipes().read_blob(step.blob_hash.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!(String::from_utf8(bytes).unwrap(), world.test.tree.get(SHARED).unwrap());

    // A run that ended in the middle does not count the landing again.
    let site = world.test.site(None).unwrap();
    site.landings().update(&record, |record| record.work.as_mut().unwrap().steps.recipe = Some(RecipeStep::Started)).unwrap();
    reconcile(&world.test).await;
    assert_eq!(world.recipes().get(&used.id).unwrap().unwrap().capture_count, 1);

    landing_reverted(&world.test, &record.cr_id, "reverted by IN-1");
    assert_eq!(world.recipes().get(&used.id).unwrap().unwrap().status, Status::Quarantined);
}

#[tokio::test]
async fn a_secret_is_never_kept() {
    let world = World::new().await;
    let secret = format!("export const k = \"sk-ant-{}\";\n", "api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH");
    let capture = |text: &'static str| RecipeCapture {
        intent: "Add the zorblax key",
        checkpoint_id: "cp",
        files: vec![("src/key.ts", None, Some(text))],
        oracle: SoulOracle { kind: OracleKind::Test, passed: true, command: Some("npm test".into()), signature: None },
    };
    let secret: &'static str = secret.leak();
    assert_eq!(world.recipes().capture(&capture(secret)).await.unwrap(), Captured::Skipped("secret_detected".into()));
    assert_eq!(world.recipes().capture(&capture("a\0b")).await.unwrap(), Captured::Skipped("too_large".into()));
    assert_eq!(world.memory.brain().db().unwrap().count("SELECT COUNT(*) FROM brain_recipes", []).unwrap(), 0);
    assert_eq!(world.recipes().read_blob(&crypto::sha256_hex(secret)).await.unwrap(), None);
}

fn greeter(n: i64) -> Ticket {
    Ticket { title: "Add the zorblax greeter module".into(), assignee: Some("engineer-1".into()), ..ticket(n) }
}

/// Makes the recipe of the first ticket a verified one, on a tree that is back at its base.
async fn verified(world: &World) -> String {
    world.test.queued(greeter(1), &[("src/new.ts", "verified bytes\n")]).await;
    assert!(world.test.land_all(&[1]).await[0].is_landed());
    let id = world.record(1).work.unwrap().recipe.unwrap().id;
    recipes::transition(&world.memory.brain().db().unwrap(), &id, Status::Verified).unwrap();
    world.test.tree.set("src/new.ts", None);
    id
}

/// ORG-187: no session of an engineer for a repeat, and the review still comes next.
#[tokio::test]
async fn an_exact_repeat_needs_no_engineer() {
    let world = World::new().await;
    let recipe = verified(&world).await;
    world.test.store.put(&greeter(2), PM).unwrap();
    let crew = Crew { recipe_replay: true, ..world.crew() };
    let done = crew.lane(None).unwrap().engineer("KX-2", &[]).await.unwrap();
    assert_eq!((done.sessions, done.ticket.state, done.recipe_id.as_ref()), (0, TicketState::InReview, Some(&recipe)));
    assert!(world.seats.asked.lock().is_empty());
    let change = world.test.store.get::<ChangeRequest>(&done.change_id.unwrap()).unwrap().unwrap();
    assert_eq!((change.recipe_id.as_ref(), change.oracles[0].passed), (Some(&recipe), true));
    assert_eq!(world.test.tree.get("src/new.ts"), None, "only the checkout has it");
    let stats = world.recipes().get(&recipe).unwrap().unwrap().stats;
    assert_eq!((stats.ok, stats.replays), (1, 1));
}

/// What does not fit goes to the engineer, and a red replay is taken back before.
#[tokio::test]
async fn a_recipe_that_does_not_fit_goes_to_the_engineer() {
    type Change = Box<dyn Fn(&World) -> Ticket>;
    let cases: [(&str, Change); 6] = [
        (
            "drift",
            Box::new(|world| {
                world.test.tree.set("src/new.ts", Some("someone else's\n"));
                greeter(2)
            }),
        ),
        ("other words", Box::new(|_| Ticket { title: "Add the zorblax farewell module".into(), ..greeter(2) })),
        ("scope", Box::new(|_| Ticket { scope: strings(&["lib/**"]), ..greeter(2) })),
        (
            "no bytes",
            Box::new(|_| {
                forget_bytes();
                greeter(2)
            }),
        ),
        (
            "a red check",
            Box::new(|world| {
                world.test.tree.is_red_with("src/new.ts");
                greeter(2)
            }),
        ),
        ("off", Box::new(|_| greeter(2))),
    ];
    for (why, change) in cases {
        let world = World::new().await;
        let recipe = verified(&world).await;
        world.test.store.put(&change(&world), PM).unwrap();
        let crew = Crew { recipe_replay: why != "off", ..world.crew() };
        drop(crew.lane(None).unwrap().engineer("KX-2", &[]).await.unwrap());
        assert_eq!(world.seats.asked.lock().iter().filter(|asked| asked.output == crate::outputs::OutputKind::ChangeRequest).count(), 1, "{why}");
        let stats = world.recipes().get(&recipe).unwrap().unwrap().stats;
        assert_eq!((stats.failed_verify, stats.ok), (i64::from(why == "a red check"), 0), "{why}");
        if why == "a red check" {
            assert_eq!(world.test.trees.get("KX-2", "src/new.ts"), None);
        }
    }
}

/// The cleaning of the checkpoints has taken the contents away.
fn forget_bytes() {
    std::fs::remove_dir_all(knox_util::paths::global().join("checkpoints")).unwrap();
}

/// ORG-083.
#[tokio::test]
async fn an_engineer_starts_from_the_playbook() {
    let world = World::new().await;
    let recipe = verified(&world).await;
    let similar = Ticket { title: "Add the zorblax greeter module again".into(), ..greeter(2) };
    let playbook = playbook_for(world.test.recipes.as_deref(), &similar).unwrap();
    assert_eq!(playbook.matched.recipe.id, recipe);
    let body = &playbook.section.body;
    assert!(playbook.section.title.starts_with("Playbook: ") && body.contains("1. write_file src/new.ts"), "{:?}", playbook.section);
    assert!(body.contains("It was verified by: test `npm test`."), "{body}");
    assert!(
        playbook_for(world.test.recipes.as_deref(), &Ticket { title: "Translate the onboarding page".into(), acceptance: Vec::new(), ..ticket(3) }).is_none()
    );

    world.test.store.put(&similar, PM).unwrap();
    drop(world.crew().lane(None).unwrap().engineer("KX-2", &[]).await.unwrap());
    let asked = world.seats.asked.lock();
    assert!(asked[0].sections.iter().any(|section| section.title == playbook.section.title));
    drop(asked);
    // The store fails: the engineer starts without it.
    world.run("DROP TABLE brain_recipe_steps");
    assert!(playbook_for(world.test.recipes.as_deref(), &similar).is_none());
}

/// Only the CEO makes a recipe a skill, and only while it still deserves it.
#[tokio::test]
async fn a_recipe_becomes_a_skill_when_the_ceo_says_so() {
    let world = World::new().await;
    let id = verified(&world).await;
    let recipe = |world: &World| world.recipes().get(&id).unwrap().unwrap();
    assert_eq!(propose_skill(&world.test, &recipe(&world), "librarian", "It worked.").unwrap(), None, "it was never repeated");
    for _ in 0..5 {
        world.recipes().record_replay(&id, ReplayOutcome::Ok).unwrap();
    }
    let asked = propose_skill(&world.test, &recipe(&world), "librarian", "It worked five times.").unwrap().unwrap();
    assert_eq!(propose_skill(&world.test, &recipe(&world), "librarian", "Again.").unwrap().unwrap().id, asked.id);
    let effect = asked.effect.unwrap();
    assert_eq!((effect.kind, effect.target.as_str()), (DecisionEffectKind::SkillPromote, id.as_str()));
    let skills = world.folder.path().join(".knoxcoder/skills");
    let done = promote_skill(world.recipes(), &skills, &effect).unwrap();
    let message = done.message.replace('\\', "/");
    assert!(message.contains(" written to .knoxcoder/skills/") || message.contains(" written to skills/"), "{message}");
    assert_eq!(std::fs::read_dir(&skills).unwrap().count(), 1);

    // The bundle of the team has it once, and a skill that the project wrote itself comes first (ORG-144).
    let twin = Recipe { id: "zz".into(), ..recipe(&world) };
    let sops = team_skills(&[twin, recipe(&world)]);
    let [sop] = sops.as_slice() else { panic!("{sops:?}") };
    assert!(sop.content.contains("## Verify") && !sop.content.contains("base_hash"), "{}", sop.content);
    let project = TempDir::new("org-team");
    let exported = || team_bundle::export(project.path(), None, sops.clone()).0.files;
    assert_eq!(exported(), [sop.clone()]);
    let own = project.path().join(&sop.path);
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "mine").unwrap();
    assert_eq!(exported().iter().map(|file| file.content.as_str()).collect::<Vec<_>>(), ["mine"]);

    world.recipes().undo(&RecipeUse { id: id.clone(), how: RecipeOrigin::Captured }).unwrap();
    let refused = promote_skill(world.recipes(), &skills, &effect).unwrap_err().to_string();
    assert!(refused.contains("no longer eligible"), "{refused}");
    assert_eq!(team_skills(&[recipe(&world)]), []);
}
