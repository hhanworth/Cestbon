//! 媒体生产者异步等待队列空间，音频工作线程阻塞读取。两端均在设备回调之外。
use super::AudioError;
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(super) enum End {
    Open,
    Eof,
    Failed(String),
    Cancelled,
}

struct Buffer<T> {
    items: VecDeque<(T, OwnedSemaphorePermit)>,
    end: End,
}

struct Pipe<T> {
    buffer: Mutex<Buffer<T>>,
    readable: Condvar,
    space: Arc<Semaphore>,
}

trait Cancel: Send + Sync {
    fn cancel(&self);
}

impl<T: Send> Cancel for Pipe<T> {
    fn cancel(&self) {
        let mut buffer = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        buffer.end = End::Cancelled;
        buffer.items.clear();
        self.space.close();
        self.readable.notify_all();
    }
}

/// 取消当前输入流，同时唤醒等待首帧的读取者和等待缓冲空间的写入者。
#[derive(Clone)]
pub struct StreamCancel(Arc<dyn Cancel>);

impl StreamCancel {
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

pub(super) struct Writer<T>(Arc<Pipe<T>>);
pub(super) struct Reader<T: Send>(Arc<Pipe<T>>);

pub(super) fn channel<T: Send>(capacity: usize) -> (Writer<T>, Reader<T>) {
    let pipe = Arc::new(Pipe {
        buffer: Mutex::new(Buffer {
            items: VecDeque::new(),
            end: End::Open,
        }),
        readable: Condvar::new(),
        space: Arc::new(Semaphore::new(capacity)),
    });
    (Writer(pipe.clone()), Reader(pipe))
}

impl<T> Writer<T> {
    pub(super) async fn send(&mut self, item: T, cost: u32) -> Result<(), AudioError> {
        let permit = self
            .0
            .space
            .clone()
            .acquire_many_owned(cost)
            .await
            .map_err(|_| AudioError::Source("媒体流已关闭".into()))?;
        let mut buffer = self.0.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(buffer.end, End::Open) {
            return Err(AudioError::Source("媒体流已关闭".into()));
        }
        buffer.items.push_back((item, permit));
        self.0.readable.notify_one();
        Ok(())
    }

    pub(super) fn end(&self, end: End) {
        let mut buffer = self.0.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(buffer.end, End::Open) {
            buffer.end = end;
            self.0.readable.notify_one();
        }
    }
}

impl<T> Drop for Writer<T> {
    fn drop(&mut self) {
        self.end(End::Failed("媒体源提前关闭".into()));
    }
}

impl<T: Send + 'static> Reader<T> {
    pub(super) fn cancellation(&self) -> StreamCancel {
        StreamCancel(self.0.clone())
    }

    pub(super) fn next(&mut self) -> Result<Option<T>, AudioError> {
        let pipe = &self.0;
        let buffer = pipe.buffer.lock().unwrap_or_else(|e| e.into_inner());
        let mut buffer = pipe
            .readable
            .wait_while(buffer, |b| b.items.is_empty() && matches!(b.end, End::Open))
            .unwrap_or_else(|e| e.into_inner());
        if let Some((item, _permit)) = buffer.items.pop_front() {
            return Ok(Some(item));
        }
        match &buffer.end {
            End::Eof => Ok(None),
            End::Failed(reason) => Err(AudioError::Source(reason.clone())),
            _ => Err(AudioError::Source("媒体流已取消".into())),
        }
    }
}

impl<T: Send> Drop for Reader<T> {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
