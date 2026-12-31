// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finding memories for a question, and the context that a turn gets of them. Retrieval is lexical: no embeddings, no neural
//! or LLM reranking.

pub mod ablation;
pub mod admission;
pub mod class;
pub mod context;
pub mod coverage;
pub mod fusion;
pub mod gate;
pub mod graph;
pub mod item;
mod neighbours;
pub mod patterns;
pub mod ppr;
pub mod query;
pub mod rank;
pub mod read;
pub mod ripgrep;
pub mod sections;
pub mod select;
pub mod standing;
pub mod synonyms;
pub mod tasks;
pub mod timeline;
pub mod tree;
pub mod trigrams;

#[cfg(test)]
mod tests;
