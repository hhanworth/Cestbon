//! 当前已授权账号的异步原生歌词请求。
use crate::{Command, NativeError, NativeRuntime};
use std::time::Duration;
use tokio::sync::oneshot;

pub(crate) enum LyricsCommand {
    Start(u64, oneshot::Sender<Result<u64, NativeError>>),
    Poll(u64, oneshot::Sender<Result<Option<String>, NativeError>>),
    Close(u64),
}
impl LyricsCommand {
    pub(crate) fn fail(self, error: NativeError) {
        match self {
            Self::Start(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Poll(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Close(_) => {}
        }
    }
}
struct Request {
    runtime: NativeRuntime,
    id: u64,
}
impl Drop for Request {
    fn drop(&mut self) {
        let commands = self.runtime.0.commands.clone();
        let id = self.id;
        tokio::runtime::Handle::current().spawn_blocking(move || {
            let _ = commands.send(Command::Lyrics(LyricsCommand::Close(id)));
        });
    }
}
impl NativeRuntime {
    /// 从已打开的原生账号异步读取 TTML；返回空值表示来源未提供歌词。
    pub async fn lyrics(&self, song: u64) -> Result<Option<String>, NativeError> {
        if song == 0 {
            return Err(NativeError::MediaSource("歌词曲目 ID 无效".into()));
        }
        let run = async {
            let (send, receive) = oneshot::channel();
            self.submit(Command::Lyrics(LyricsCommand::Start(song, send)))?;
            let id = receive.await.map_err(|_| NativeError::Unavailable)??;
            let request = Request {
                runtime: self.clone(),
                id,
            };
            loop {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let (send, receive) = oneshot::channel();
                match self.submit(Command::Lyrics(LyricsCommand::Poll(request.id, send))) {
                    Err(NativeError::Busy) => continue,
                    other => other?,
                }
                if let Some(text) = receive.await.map_err(|_| NativeError::Unavailable)?? {
                    return Ok((!text.is_empty()).then_some(text));
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(25), run)
            .await
            .map_err(|_| NativeError::MediaSource("Apple 歌词请求超时".into()))?
    }
}
