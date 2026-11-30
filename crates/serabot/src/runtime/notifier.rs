//! Outbound notification fan-out for replies, voice and approval requests.

use super::*;

#[derive(Debug, Clone)]
pub struct ApprovalNotice {
    pub approval: Approval,
    pub action: Action,
}

#[async_trait]
pub trait Notifier: Send + Sync {
    /// Deliver one text message to the acting user's conversation. The
    /// user id scopes the delivery (event rows, per-user transports).
    async fn send_text(&self, user_id: &str, conversation_id: &str, text: &str) -> Result<()>;
    async fn approval_requested(
        &self,
        user_id: &str,
        conversation_id: &str,
        notice: &ApprovalNotice,
    ) -> Result<()>;

    /// Deliver one voice reply. The default falls back to text so a transport
    /// that cannot carry audio still delivers the content; Telegram overrides
    /// it with a real voice note.
    async fn send_voice(
        &self,
        user_id: &str,
        conversation_id: &str,
        text: &str,
        _audio: &[u8],
    ) -> Result<()> {
        self.send_text(user_id, conversation_id, text).await
    }
}

pub struct NullNotifier;

#[async_trait]
impl Notifier for NullNotifier {
    async fn send_text(&self, _user_id: &str, _conversation_id: &str, _text: &str) -> Result<()> {
        Ok(())
    }

    async fn approval_requested(
        &self,
        _user_id: &str,
        _conversation_id: &str,
        _notice: &ApprovalNotice,
    ) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct CompositeNotifier {
    targets: Vec<Arc<dyn Notifier>>,
}

impl CompositeNotifier {
    pub fn new(targets: Vec<Arc<dyn Notifier>>) -> Self {
        Self { targets }
    }
}

#[async_trait]
impl Notifier for CompositeNotifier {
    async fn send_text(&self, user_id: &str, conversation_id: &str, text: &str) -> Result<()> {
        let mut first_error = None;
        for target in &self.targets {
            if let Err(error) = target.send_text(user_id, conversation_id, text).await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn approval_requested(
        &self,
        user_id: &str,
        conversation_id: &str,
        notice: &ApprovalNotice,
    ) -> Result<()> {
        let mut first_error = None;
        for target in &self.targets {
            if let Err(error) = target
                .approval_requested(user_id, conversation_id, notice)
                .await
            {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn send_voice(
        &self,
        user_id: &str,
        conversation_id: &str,
        text: &str,
        audio: &[u8],
    ) -> Result<()> {
        let mut first_error = None;
        for target in &self.targets {
            if let Err(error) = target
                .send_voice(user_id, conversation_id, text, audio)
                .await
            {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct MockNotifier {
        text_calls: AtomicUsize,
        voice_calls: AtomicUsize,
        fail_voice: bool,
    }

    impl MockNotifier {
        fn new(fail_voice: bool) -> Self {
            Self {
                text_calls: AtomicUsize::new(0),
                voice_calls: AtomicUsize::new(0),
                fail_voice,
            }
        }
    }

    #[async_trait]
    impl Notifier for MockNotifier {
        async fn send_text(
            &self,
            _user_id: &str,
            _conversation_id: &str,
            _text: &str,
        ) -> Result<()> {
            self.text_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn approval_requested(
            &self,
            _user_id: &str,
            _conversation_id: &str,
            _notice: &ApprovalNotice,
        ) -> Result<()> {
            Ok(())
        }

        async fn send_voice(
            &self,
            _user_id: &str,
            _conversation_id: &str,
            _text: &str,
            _audio: &[u8],
        ) -> Result<()> {
            self.voice_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_voice {
                return Err(SeraError::Internal("voice delivery failed".into()));
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn composite_send_voice_fans_out_to_all_targets_without_text_fallback() {
        let first = Arc::new(MockNotifier::new(false));
        let second = Arc::new(MockNotifier::new(false));
        let composite = CompositeNotifier::new(vec![first.clone(), second.clone()]);

        composite
            .send_voice("user-1", "conv-1", "hello", b"ogg-audio")
            .await
            .expect("send_voice succeeds");

        assert_eq!(first.voice_calls.load(Ordering::SeqCst), 1);
        assert_eq!(second.voice_calls.load(Ordering::SeqCst), 1);
        assert_eq!(first.text_calls.load(Ordering::SeqCst), 0);
        assert_eq!(second.text_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn composite_send_voice_continues_after_error_and_returns_first() {
        let first = Arc::new(MockNotifier::new(true));
        let second = Arc::new(MockNotifier::new(false));
        let composite = CompositeNotifier::new(vec![first.clone(), second.clone()]);

        let err = composite
            .send_voice("user-1", "conv-1", "hello", b"ogg-audio")
            .await
            .expect_err("first target error is returned");
        assert!(err.to_string().contains("voice delivery failed"));
        assert_eq!(first.voice_calls.load(Ordering::SeqCst), 1);
        assert_eq!(second.voice_calls.load(Ordering::SeqCst), 1);
        assert_eq!(first.text_calls.load(Ordering::SeqCst), 0);
        assert_eq!(second.text_calls.load(Ordering::SeqCst), 0);
    }
}
