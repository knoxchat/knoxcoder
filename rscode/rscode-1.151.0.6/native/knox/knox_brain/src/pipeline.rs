// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What memory does in every turn of a chat (`MemoryPipeline.ts`, MEM-31).
//!
//! Before the model is called: S, T, A, P, H, B_g, B_s ([`before`]). S takes the message in, T, A and P turn the working memory to it, H
//! searches, B_g picks procedures and B_s writes the block of the prompt. After the answer: what it stated is learned ([`after`]).
//! Everything here is a plain function on the database and the state of one conversation; [`crate::memory`] holds both.

pub mod after;
pub mod attention;
pub mod before;
pub mod buffer;
pub mod goal;
pub mod phases;
pub mod session;
pub mod shown;
pub mod working_memory;
