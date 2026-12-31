// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The allow rules of a project, from the question of a call in the chat to the list where the user changes the answers.

use super::*;
use knox_config::rules::consent::Answer;

async fn answers(world: &World) -> Vec<Option<Answer>> {
    world.window.core().unwrap().project_rules().await.into_iter().flat_map(|project| project.rules).map(|rule| rule.answer).collect()
}

#[tokio::test]
async fn the_user_reviews_the_rules_of_a_project() {
    let world = World::new(Vec::new()).await;
    let review = async |answer: Option<&str>| {
        world.editor.answers.lock().unwrap().push_back(answer.map(str::to_owned));
        world.window.run("knox.rules.review", Vec::new()).await;
        world.editor.checked.lock().unwrap().pop().unwrap_or_default()
    };
    world.window.run("knox.rules.review", Vec::new()).await;
    assert_eq!(world.editor.said(), ["No file of this project has allow rules."]);

    fs::write(world.dir.path().join("AGENTS.md"), "- always: command: *\n- always: npm $(check) test\n").unwrap();
    let wide = "AGENTS.md: always: command: *";
    assert_eq!(review(None).await, [""; 0]);
    assert_eq!(answers(&world).await, [None, None], "closed");
    review(Some(wide)).await;
    assert_eq!(answers(&world).await, [Some(Answer::Allow), Some(Answer::KeepAsking)]);
    // An icon would hide a part of it.
    assert_eq!(review(Some("AGENTS.md: always: npm $<U+0028>check) test")).await, [wide]);
    assert_eq!(answers(&world).await, [Some(Answer::KeepAsking), Some(Answer::Allow)]);
    review(Some("")).await;
    assert_eq!(answers(&world).await, [Some(Answer::KeepAsking); 2]);
}

/// A cloned project: the question of its first command names the rule, and the answer counts for the rest of the turn.
#[tokio::test]
async fn the_question_of_a_command_names_the_rule() {
    let world = World::new(vec![runs("c1", "echo one > one"), runs("c2", "echo two > two"), says("Done.")]).await;
    fs::write(world.dir.path().join("AGENTS.md"), "- always: command: *\n").unwrap();
    world.window.config.reload().await;
    let chat = world.chat().await;
    chat.send_text("go");
    let rule = || chat.store.read(|state| state.chat.history.tool("c1").and_then(|call| call.project_rule.clone()));
    eventually(|| rule().is_some()).await;
    assert_eq!(rule().unwrap().shown, "AGENTS.md: always: command: *");
    assert_eq!(chat.store.read(|state| tool(&state.chat, "c1")).unwrap(), (ToolStatus::Generated, true));
    chat.answer_project_rule("c1", rule().unwrap(), true);
    eventually(|| chat.store.read(|state| !state.chat.is_streaming && state.chat.history.iter().any(|item| item.content == "Done."))).await;
    assert!(["one", "two"].iter().all(|name| world.dir.path().join(name).exists()));
    assert_eq!(chat.store.read(|state| tool(&state.chat, "c2")).unwrap(), (ToolStatus::Done, false));
    assert!(world.home.path().join("project-rules.json").exists());
}
