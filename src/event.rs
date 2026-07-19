use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Review,
    Approved,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EventMetadata {
    pub generation: u64,
    pub kind: EventKind,
    pub body_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
}

impl EventMetadata {
    pub fn new(
        generation: u64,
        kind: EventKind,
        body: &str,
        session_id: Option<String>,
        round: Option<u32>,
    ) -> Self {
        Self {
            generation,
            kind,
            body_hash: content_hash(body.as_bytes()),
            session_id,
            round,
        }
    }
}

pub fn content_hash(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}

pub fn render_approved(generation: u64, session_id: Option<&str>) -> String {
    let mut out = String::from("---\nmiel-event: approved\n");
    if let Some(session_id) = session_id {
        out.push_str(&format!("session: {session_id}\n"));
    }
    out.push_str(&format!(
        "generation: {generation}\n---\n\n# Approved\n\nレビューループを終了する。stage と commit は自動実行せず、その後の人間からの明示的な依頼に従うこと。\n"
    ));
    out
}

pub fn render_cancelled(generation: u64, session_id: &str, head: Option<&str>) -> String {
    let mut out =
        format!("---\nmiel-event: cancelled\nsession: {session_id}\ngeneration: {generation}\n");
    if let Some(head) = head {
        out.push_str(&format!("head: {head}\n"));
    }
    out.push_str(
        "---\n\n# Cancelled\n\nHEAD が変わり作業対象を継続できなくなったため、レビューループを終了する。これは Approve ではない。\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_metadata_round_trips() {
        let metadata = EventMetadata {
            generation: 7,
            kind: EventKind::Review,
            body_hash: content_hash(b"review"),
            session_id: Some("session-0000000000000001".into()),
            round: Some(2),
        };

        let json = serde_json::to_string(&metadata).unwrap();
        assert_eq!(
            serde_json::from_str::<EventMetadata>(&json).unwrap(),
            metadata
        );
    }

    #[test]
    fn terminal_event_can_omit_session_and_round() {
        let metadata = EventMetadata {
            generation: 8,
            kind: EventKind::Approved,
            body_hash: content_hash(b"approved"),
            session_id: None,
            round: None,
        };

        let json = serde_json::to_string(&metadata).unwrap();
        assert!(!json.contains("session_id"));
        assert!(!json.contains("round"));
    }

    #[test]
    fn terminal_events_render_frontmatter_and_instructions() {
        let approved = render_approved(3, None);
        assert!(approved.contains("miel-event: approved"));
        assert!(!approved.contains("session:"));
        assert!(approved.contains("自動実行せず"));

        let cancelled = render_cancelled(4, "session-1", Some("abc"));
        assert!(cancelled.contains("miel-event: cancelled"));
        assert!(cancelled.contains("session: session-1"));
        assert!(cancelled.contains("head: abc"));
        assert!(cancelled.contains("Approve ではない"));
    }
}
