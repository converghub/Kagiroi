//! chat（会話と応答）: what an agent says and how its answer comes — a
//! loader while it works, the answer as it streams, the field to write in.
//! Written by the chat group alone: add a file a part (`CONTRACT.md`) and
//! list its `PART` in `PARTS` below, in the checklist's order.

use super::PartV1;

pub(super) mod ai_answer;
pub(super) mod away_summary;
pub(super) mod chat_composer;
pub(super) mod cited_answer;
pub(super) mod code_block;
pub(super) mod collaboration_stream;
pub(super) mod comment_thread;
pub(super) mod comments_panel;
pub(super) mod deep_research_progress;
pub(super) mod email_draft;
pub(super) mod message_actions;
pub(super) mod model_picker;
pub(super) mod model_router;
pub(super) mod prompt_history;
pub(super) mod prompt_library;
pub(super) mod reasoning_summary;
pub(super) mod response_stream;
pub(super) mod setup_guide;
pub(super) mod smart_recommendation;
pub(super) mod thinking_loader;
pub(super) mod thinking_state;
pub(super) mod tips_panel;
pub(super) mod writing_assistant;

pub(super) const PARTS: &[&PartV1] = &[
    &ai_answer::PART,
    &cited_answer::PART,
    &chat_composer::PART,
    &response_stream::PART,
    &thinking_loader::PART,
    &thinking_state::PART,
    &reasoning_summary::PART,
    &deep_research_progress::PART,
    &writing_assistant::PART,
    &message_actions::PART,
    &model_picker::PART,
    &model_router::PART,
    &prompt_history::PART,
    &prompt_library::PART,
    &email_draft::PART,
    &comment_thread::PART,
    &comments_panel::PART,
    &collaboration_stream::PART,
    &away_summary::PART,
    &tips_panel::PART,
    &smart_recommendation::PART,
    &setup_guide::PART,
    &code_block::PART,
];
