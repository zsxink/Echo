//! Shared helpers for transfer checkpoint tests.
use super::harness::server::{Request, Server};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_object_store::{S3Client, UploadCheckpoint, UploadCheckpointFile, UploadControl};
use std::fs;
use std::path::{Path, PathBuf};

pub struct FileControl {
    pub file: UploadCheckpointFile,
    pub stop: Option<StoreError>,
    pub stop_after_part: Option<StoreError>,
}

impl FileControl {
    pub const fn new(path: PathBuf) -> Self {
        Self {
            file: UploadCheckpointFile::new(path),
            stop: None,
            stop_after_part: None,
        }
    }
}

impl UploadControl for FileControl {
    fn check(&mut self) -> StoreResult<()> {
        self.stop.map_or(Ok(()), Err)
    }

    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>> {
        self.file.load()
    }

    fn replace(&mut self, checkpoint: Option<&UploadCheckpoint>) -> StoreResult<()> {
        self.file.replace(checkpoint)?;
        if checkpoint.is_some_and(|saved| parts_of(saved) == 1) {
            if let Some(stop) = self.stop_after_part.take() {
                self.stop = Some(stop);
            }
        }
        Ok(())
    }
}

pub fn parts_of(checkpoint: &UploadCheckpoint) -> usize {
    serde_json::to_value(checkpoint).unwrap()["parts"]
        .as_array()
        .unwrap()
        .len()
}

pub fn client() -> (Server, S3Client) {
    let server = Server::new();
    let mut client = server.client();
    client.verify_transfer_contract(&server.cleanup()).unwrap();
    server.reset_log();
    (server, client)
}

pub fn checkpoint_json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

pub fn write_json(path: &Path, value: &serde_json::Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

pub fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}

pub fn part_puts(requests: &[Request]) -> Vec<u16> {
    requests
        .iter()
        .filter(|request| request.method == "PUT" && request.query.contains_key("partNumber"))
        .map(|request| request.query["partNumber"].parse().unwrap())
        .collect()
}

pub fn begins(requests: &[Request]) -> usize {
    requests
        .iter()
        .filter(|request| request.method == "POST" && request.query.contains_key("uploads"))
        .count()
}

pub fn completions(requests: &[Request]) -> usize {
    requests
        .iter()
        .filter(|request| request.method == "POST" && request.query.contains_key("uploadId"))
        .count()
}
