use super::ValueNotification;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::sync::{Mutex, PoisonError};

/// Passes each notification on to every subscriber, in order and without losing any.
///
/// A subscriber that does not keep up makes its own queue grow. The bytes of a UART are worth that;
/// a bounded channel would drop some of them without anyone noticing.
#[derive(Debug, Default)]
pub struct NotificationQueues(Mutex<Vec<UnboundedSender<ValueNotification>>>);

impl NotificationQueues {
    /// Everything sent from now on. The stream ends when the queues are dropped.
    pub fn subscribe(&self) -> UnboundedReceiver<ValueNotification> {
        let (sender, receiver) = unbounded();
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(sender);
        receiver
    }

    /// Does not wait. Without subscribers the notification is gone.
    pub fn send(&self, notification: ValueNotification) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|subscriber| subscriber.unbounded_send(notification.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{FutureExt, StreamExt};

    fn notification(n: u16) -> ValueNotification {
        ValueNotification {
            uuid: Default::default(),
            service_uuid: Default::default(),
            value: n.to_be_bytes().to_vec(),
        }
    }

    #[test]
    fn every_subscriber_gets_everything_and_a_dropped_one_is_forgotten() {
        let queues = NotificationQueues::default();
        let first = queues.subscribe();
        let second = queues.subscribe();
        drop(queues.subscribe());
        for n in 0..5000 {
            queues.send(notification(n));
        }
        assert_eq!(queues.0.lock().unwrap().len(), 2);
        drop(queues);
        for receiver in [first, second] {
            let received = receiver.collect::<Vec<_>>().now_or_never().unwrap();
            assert!(received.into_iter().eq((0..5000).map(notification)));
        }
    }
}
