//! Persist one sequence-bound acknowledgement for every successful publication.
//! Use the production `LibraryCommit` representation, outside the `RustFS` prefix.
use echo_core::{
    application::ports::object_store::Snapshot,
    domain::{
        library::{
            durability::{ChangeOrigin, LibraryBatch, LibraryCommit},
            LibraryId,
        },
        object_store::{
            journal::{Body, Fact, Scope},
            writer::Intent,
        },
    },
};
use std::{fs, io::Write, path::PathBuf};
use uuid::Uuid;

#[derive(Default)]
pub struct Journal {
    pub bytes: u64,
    pub path: PathBuf,
    previous: Option<String>,
}

impl Journal {
    pub fn new(path: PathBuf) -> Self {
        fs::create_dir(&path).unwrap();
        Self {
            path,
            ..Self::default()
        }
    }

    pub fn append(&mut self, seq: u64, snapshot: &Snapshot, edit: &Intent) {
        let head = &snapshot.head;
        let scope = Scope {
            local: LibraryId::from_uuid(Uuid::from_u128(4)),
            shared: head.library_id,
            generation: head.generation,
            writer: head.initial_publish.writer_id,
        };
        let mut batch =
            LibraryBatch::new(edit.operation_id, scope.local, ChangeOrigin::Remote, vec![]);
        batch.state.push(
            Fact::change(
                scope,
                Body::Anchor {
                    head: Box::new(head.clone()),
                    token: snapshot.token.clone(),
                },
            )
            .unwrap(),
        );
        batch.state.push(
            Fact::change(
                scope,
                Body::Confirmed {
                    key: edit.key(),
                    value: Some(Box::new(edit.local.clone())),
                },
            )
            .unwrap(),
        );
        let digest =
            LibraryCommit::calculate_digest(&batch, seq, self.previous.as_deref()).unwrap();
        let receipt = LibraryCommit {
            batch,
            library_commit_seq: seq,
            predecessor_digest: self.previous.replace(digest.clone()),
            digest,
        };
        receipt.validate().unwrap();
        let bytes = serde_json::to_vec(&receipt).unwrap();
        assert!(bytes.len() < 16 * 1024);
        let mut file = fs::File::create_new(self.path.join(format!("{seq}.json"))).unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_data().unwrap();
        self.bytes += bytes.len() as u64;
    }

    pub fn verify(&self, count: u64) {
        let mut previous = None;
        let mut bytes = 0;
        for seq in 1..=count {
            let data = fs::read(self.path.join(format!("{seq}.json"))).unwrap();
            bytes += data.len() as u64;
            let receipt: LibraryCommit = serde_json::from_slice(&data).unwrap();
            receipt.validate().unwrap();
            assert_eq!(receipt.library_commit_seq, seq);
            assert_eq!(receipt.predecessor_digest, previous);
            previous = Some(receipt.digest);
        }
        assert_eq!(bytes, self.bytes);
        assert_eq!(previous, self.previous);
    }
}
