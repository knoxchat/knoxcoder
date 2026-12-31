// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Edits of an `org.yaml` that keep its comments, its order and its style.
//!
//! An edit only changes the text. Whether the result is an organisation is for [`super::OrgChart::of_yaml`] to say.

use super::{OrgChart, TeamSpec, WORKSPACE_ORG_YAML};
use crate::TEXTS;
use crate::types::Team;
use anyhow::{Context, Result, bail, ensure};
use knox_config::yaml::{Content, Document, Node, Options, ScalarValue};
use serde_json::{Value, json};

/// A step into a map or a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Key<'a> {
    Name(&'a str),
    Index(usize),
}

pub(crate) struct OrgYaml(Document);

fn is_null(node: &Node) -> bool {
    matches!(&node.content, Content::Scalar(scalar) if scalar.value == ScalarValue::Null)
}

fn child<'n>(node: &'n Node, key: Key) -> Option<&'n Node> {
    match key {
        Key::Name(name) => node.get(name),
        Key::Index(index) => node.items()?.get(index),
    }
}

fn child_mut<'n>(node: &'n mut Node, key: Key) -> Option<&'n mut Node> {
    match key {
        Key::Name(name) => node.get_mut(name),
        Key::Index(index) => node.items_mut()?.get_mut(index),
    }
}

/// A new value in lists and maps for the steps that lead to it.
fn wrapped(path: &[Key], value: Node) -> Result<Node> {
    let Some((key, rest)) = path.split_first() else { return Ok(value) };
    let value = wrapped(rest, value)?;
    let mut node = Node::from(&if matches!(key, Key::Name(_)) { json!({}) } else { json!([]) });
    set(&mut node, &[*key], value)?;
    Ok(node)
}

fn set(node: &mut Node, path: &[Key], value: Node) -> Result<()> {
    let Some((key, rest)) = path.split_first() else { bail!("no setting is named") };
    if !rest.is_empty()
        && let Some(inner) = child_mut(node, *key).filter(|inner| !is_null(inner))
    {
        ensure!(inner.is_map() || inner.items().is_some(), "a value is in the way");
        return set(inner, rest, value);
    }
    let value = wrapped(rest, value)?;
    match *key {
        Key::Name(name) => {
            ensure!(node.is_map(), "\"{name}\" is not in a map");
            node.set(name, value);
        }
        Key::Index(index) => {
            let items = node.items_mut().with_context(|| format!("{index} is not in a list"))?;
            ensure!(index <= items.len(), "there is no row {index}");
            match items.get_mut(index) {
                None => items.push(value),
                // A scalar keeps its comment and its quotes.
                Some(Node { content: Content::Scalar(old), .. }) if matches!(value.content, Content::Scalar(_)) => {
                    if let Content::Scalar(new) = value.content {
                        old.value = new.value;
                    }
                }
                Some(old) => *old = value,
            }
        }
    }
    Ok(())
}

impl OrgYaml {
    /// The file, or a new one that says nothing but its version.
    pub fn parse(text: Option<&str>) -> Result<Self> {
        let mut document = Document::parse(text.unwrap_or("version: 1\n"));
        if let Some(error) = document.errors.first() {
            bail!(TEXTS.t_with("org.notYaml", &[("file", &WORKSPACE_ORG_YAML), ("error", error)]));
        }
        match &mut document.contents {
            Some(node) if node.is_map() => {
                if node.get("version").is_none() {
                    node.set("version", (&json!(1)).into());
                }
            }
            Some(node) if !is_null(node) => bail!(TEXTS.t_with("org.notMap", &[("file", &WORKSPACE_ORG_YAML)])),
            empty => *empty = Some((&json!({ "version": 1 })).into()),
        }
        Ok(Self(document))
    }

    /// The organisation of a chart that has no file, with its preset, teams and seats.
    pub fn of_chart(chart: &OrgChart) -> Result<Self> {
        let preset = chart.preset;
        let (teams, seats) = (serde_json::to_value(chart.team_specs())?, serde_json::to_value(preset.spec().seats)?);
        Ok(Self(Document::new(&json!({ "version": 1, "preset": preset, "teams": teams, "seats": seats }))))
    }

    pub fn get(&self, path: &[Key]) -> Option<&Node> {
        path.iter().try_fold(self.0.contents.as_ref()?, |node, key| child(node, *key))
    }

    pub fn set(&mut self, path: &[Key], value: &Value) -> Result<()> {
        set(self.0.contents.as_mut().context("an empty document")?, path, value.into())
    }

    /// Adds a row to a list, which it makes when there is none.
    pub fn add(&mut self, path: &[Key], value: &Value) -> Result<()> {
        match self.get(path).and_then(Node::items).map(<[Node]>::len) {
            Some(end) => self.set(&[path, &[Key::Index(end)]].concat(), value),
            None => self.set(path, &json!([value])),
        }
    }

    /// Takes a value away. One that is not there is no error.
    pub fn unset(&mut self, path: &[Key]) {
        let Some((key, parents)) = path.split_last() else { return };
        let Some(node) = parents.iter().fold(self.0.contents.as_mut(), |node, key| child_mut(node?, *key)) else { return };
        match *key {
            Key::Name(name) => drop(node.remove(name)),
            Key::Index(index) => {
                if let Some(items) = node.items_mut().filter(|items| index < items.len()) {
                    items.remove(index);
                }
            }
        }
    }

    pub fn has_list(&self, name: &str) -> bool {
        self.get(&[Key::Name(name)]).and_then(Node::items).is_some()
    }

    /// Writes the rows of a list out when the file leaves them to its preset, so that they can be edited.
    pub fn write_out(&mut self, list: &str, rows: impl serde::Serialize) -> Result<()> {
        if !self.has_list(list) {
            self.set(&[Key::Name(list)], &serde_json::to_value(rows)?)?;
        }
        Ok(())
    }

    /// Where in a list the row with this id is.
    pub fn row_of(&self, list: &str, id: &str) -> Option<usize> {
        self.get(&[Key::Name(list)])?.items()?.iter().position(|row| row.get("id").and_then(Node::as_str) == Some(id))
    }

    /// Where in a list of texts this one is.
    pub fn position(&self, list: &[Key], text: &str) -> Option<usize> {
        self.get(list)?.items()?.iter().position(|item| item.as_str() == Some(text))
    }

    pub fn to_text(&self) -> Result<String> {
        self.0.to_text(&Options { line_width: 0 })
    }
}

impl OrgChart {
    /// The teams as a file has them.
    pub(crate) fn team_specs(&self) -> Vec<TeamSpec> {
        let spec = |team: &Team| TeamSpec { id: team.id.clone(), name: team.name.clone(), lead: team.lead.clone(), owns: team.owned_paths.clone() };
        self.teams.iter().map(spec).collect()
    }
}
