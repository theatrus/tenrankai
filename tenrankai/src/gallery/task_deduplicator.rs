use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::futures::OwnedNotified;
use tokio::sync::{Notify, RwLock};

/// A task that someone is working on
#[derive(Default)]
struct PendingTask {
    notify: Arc<Notify>,
    completed: AtomicBool,
}

/// A helper struct for deduplicating concurrent tasks
/// Ensures only one instance of a task with a given key runs at a time
#[derive(Clone)]
pub struct TaskDeduplicator {
    pending_tasks: Arc<RwLock<HashMap<String, Arc<PendingTask>>>>,
}

impl TaskDeduplicator {
    /// Create a new TaskDeduplicator
    pub fn new() -> Self {
        Self {
            pending_tasks: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Check if a task should execute or wait
    /// Returns a TaskHandle that must be used to complete or wait for the task
    pub async fn should_execute(&self, key: String) -> TaskHandle {
        let mut tasks = self.pending_tasks.write().await;

        if let Some(task) = tasks.get(&key) {
            // Another task is already running for this key. Start listening
            // before the lock is released, so its end can't be missed.
            TaskHandle {
                key: key.clone(),
                deduplicator: Arc::new(self.clone()),
                is_executor: false,
                waiting_for: Some((task.clone(), task.notify.clone().notified_owned())),
            }
        } else {
            // We're the first/only task for this key
            tasks.insert(key.clone(), Arc::default());

            TaskHandle {
                key,
                deduplicator: Arc::new(self.clone()),
                is_executor: true,
                waiting_for: None,
            }
        }
    }

    /// Get a handle to execute the task, or wait until someone else has
    /// completed it and return `None`. If the one working on it gives up, for
    /// example because its client disconnected, someone waiting takes over.
    pub async fn execute_or_wait(&self, key: String) -> Option<TaskHandle> {
        loop {
            let handle = self.should_execute(key.clone()).await;
            if handle.is_executor() {
                return Some(handle);
            }
            if handle.wait().await {
                return None;
            }
        }
    }

    /// Get current number of pending tasks (for monitoring/testing)
    #[allow(dead_code)]
    pub async fn pending_count(&self) -> usize {
        self.pending_tasks.read().await.len()
    }
}

impl Default for TaskDeduplicator {
    fn default() -> Self {
        Self::new()
    }
}

/// Handle for a deduplicated task
pub struct TaskHandle {
    key: String,
    deduplicator: Arc<TaskDeduplicator>,
    is_executor: bool,
    waiting_for: Option<(Arc<PendingTask>, OwnedNotified)>,
}

impl TaskHandle {
    /// Check if this handle should execute the task
    pub fn is_executor(&self) -> bool {
        self.is_executor
    }

    /// Wait for the task to end (for non-executors). Returns whether it was
    /// completed, and not given up.
    pub async fn wait(mut self) -> bool {
        let Some((task, notified)) = self.waiting_for.take() else {
            return false;
        };
        notified.await;
        task.completed.load(Ordering::Acquire)
    }

    /// Mark the task as complete and notify waiters (for executors)
    /// This consumes the handle to ensure it can only be called once
    pub async fn complete(mut self) {
        if self.is_executor {
            // Remove the task from pending and notify all waiters
            let mut tasks = self.deduplicator.pending_tasks.write().await;
            if let Some(task) = tasks.remove(&self.key) {
                // Notify all tasks waiting on this key
                task.completed.store(true, Ordering::Release);
                task.notify.notify_waiters();
            }
            // Completion already removed this registration. Drop must not
            // schedule cleanup that could remove a newer executor for the key.
            self.is_executor = false;
        }
    }
}

/// RAII guard that ensures cleanup even if the task panics
impl Drop for TaskHandle {
    fn drop(&mut self) {
        if self.is_executor {
            // If we're dropping an executor handle without calling complete(),
            // we need to clean up to prevent memory leaks
            let deduplicator = self.deduplicator.clone();
            let key = self.key.clone();

            // Spawn a task to clean up asynchronously. There is no runtime
            // left when a queued job is dropped at shutdown.
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            runtime.spawn(async move {
                let mut tasks = deduplicator.pending_tasks.write().await;
                if let Some(task) = tasks.remove(&key) {
                    // Notify waiters that the task failed
                    task.notify.notify_waiters();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::sleep;

    #[tokio::test]
    async fn completed_handle_does_not_remove_a_new_executor() {
        let deduplicator = TaskDeduplicator::new();
        let first = deduplicator.should_execute("clip.mov".into()).await;
        first.complete().await;

        let second = deduplicator.should_execute("clip.mov".into()).await;
        assert!(second.is_executor());
        // Allow any cleanup scheduled by the completed handle to run after the
        // replacement registration has been created.
        tokio::task::yield_now().await;
        assert_eq!(deduplicator.pending_count().await, 1);
        assert!(
            !deduplicator
                .should_execute("clip.mov".into())
                .await
                .is_executor()
        );
        second.complete().await;
        assert_eq!(deduplicator.pending_count().await, 0);
    }

    #[tokio::test]
    async fn test_single_task_execution() {
        let deduplicator = TaskDeduplicator::new();

        let handle = deduplicator.should_execute("test_key".to_string()).await;
        assert!(handle.is_executor());

        // Should have one pending task
        assert_eq!(deduplicator.pending_count().await, 1);

        handle.complete().await;

        // Should be cleaned up
        assert_eq!(deduplicator.pending_count().await, 0);
    }

    #[tokio::test]
    async fn test_concurrent_task_deduplication() {
        let deduplicator = Arc::new(TaskDeduplicator::new());
        let dedup_clone = deduplicator.clone();

        // First task starts
        let handle1 = deduplicator.should_execute("test_key".to_string()).await;
        assert!(handle1.is_executor());

        // Second task should wait
        let handle2_future = tokio::spawn(async move {
            let handle2 = dedup_clone.should_execute("test_key".to_string()).await;
            assert!(!handle2.is_executor());
            handle2.wait().await;
            true
        });

        // Give the second task time to start waiting
        sleep(Duration::from_millis(50)).await;

        // Complete the first task
        handle1.complete().await;

        // Second task should complete
        let result = tokio::time::timeout(Duration::from_secs(1), handle2_future)
            .await
            .expect("Timeout waiting for task")
            .expect("Task panicked");

        assert!(result);
    }

    #[tokio::test]
    async fn test_different_keys_execute_concurrently() {
        let deduplicator = TaskDeduplicator::new();

        let handle1 = deduplicator.should_execute("key1".to_string()).await;
        let handle2 = deduplicator.should_execute("key2".to_string()).await;

        assert!(handle1.is_executor());
        assert!(handle2.is_executor());

        assert_eq!(deduplicator.pending_count().await, 2);

        handle1.complete().await;
        handle2.complete().await;

        assert_eq!(deduplicator.pending_count().await, 0);
    }

    #[tokio::test]
    async fn test_cleanup_on_drop() {
        let deduplicator = TaskDeduplicator::new();

        {
            let handle = deduplicator.should_execute("test_key".to_string()).await;
            assert!(handle.is_executor());
            // Handle dropped without complete()
        }

        // Give the cleanup task time to run
        sleep(Duration::from_millis(100)).await;

        // Should be cleaned up
        assert_eq!(deduplicator.pending_count().await, 0);
    }

    #[tokio::test]
    async fn test_multiple_waiters() {
        let deduplicator = Arc::new(TaskDeduplicator::new());

        // Start the executor
        let executor_handle = deduplicator.should_execute("test_key".to_string()).await;
        assert!(executor_handle.is_executor());

        // Give a small delay to ensure the executor is registered
        sleep(Duration::from_millis(10)).await;

        // Start multiple waiters
        let mut waiter_handles = Vec::new();
        for _ in 0..3 {
            let dedup_clone = deduplicator.clone();
            let handle = tokio::spawn(async move {
                let handle = dedup_clone.should_execute("test_key".to_string()).await;
                assert!(!handle.is_executor());
                handle.wait().await;
            });
            waiter_handles.push(handle);
        }

        // Give waiters time to start waiting
        sleep(Duration::from_millis(50)).await;

        // Complete the executor
        executor_handle.complete().await;

        // All waiters should complete
        for handle in waiter_handles {
            tokio::time::timeout(Duration::from_secs(1), handle)
                .await
                .expect("Timeout waiting for waiter")
                .expect("Waiter panicked");
        }

        assert_eq!(deduplicator.pending_count().await, 0);
    }

    #[tokio::test]
    async fn a_waiter_takes_over_when_the_executor_gives_up() {
        let deduplicator = TaskDeduplicator::new();
        let executor = deduplicator.should_execute("a.jpg".into()).await;

        let waiters: Vec<_> = (0..2)
            .map(|_| {
                let deduplicator = deduplicator.clone();
                tokio::spawn(async move {
                    match deduplicator.execute_or_wait("a.jpg".into()).await {
                        Some(handle) => {
                            handle.complete().await;
                            true
                        }
                        None => false,
                    }
                })
            })
            .collect();
        sleep(Duration::from_millis(50)).await;
        drop(executor);

        let mut took_over = 0;
        for waiter in waiters {
            let result = tokio::time::timeout(Duration::from_secs(1), waiter);
            took_over += usize::from(result.await.unwrap().unwrap());
        }
        assert!(took_over >= 1);
        assert_eq!(deduplicator.pending_count().await, 0);
    }

    #[tokio::test]
    async fn the_end_of_a_task_is_not_missed_before_waiting() {
        let deduplicator = TaskDeduplicator::new();
        let executor = deduplicator.should_execute("a.jpg".into()).await;
        let waiter = deduplicator.should_execute("a.jpg".into()).await;
        executor.complete().await;
        let completed = tokio::time::timeout(Duration::from_secs(1), waiter.wait()).await;
        assert!(completed.unwrap());
    }
}
