//! Real directory admission and recovery of batched local edits.
use super::{
    fixture::{self, Fixture},
    ids, stats, Catalog, Counter, Incremental, Kind, ObjectKey, Publisher, Record, A, B, LIST,
    LOCAL, SONG,
};
use echo_core::application::ports::{
    ControlPlanePort, DeviceIdProvider, PlaybackEditPort, PlaybackRecordRequest,
};
use echo_core::domain::ids::{PlaybackSessionId, Revision, SongId};
use echo_core::domain::library::{
    durability::ChangeOrigin, FavoriteRecord, HybridLogicalClock, PortableRecord,
};

fn playback_fixture() -> Fixture {
    let f = Fixture::new();
    f.db.configure_library_control(std::sync::Arc::new(f.control.clone()));
    f
}

fn save_play(f: &Fixture) {
    let request = PlaybackRecordRequest {
        session: PlaybackSessionId::new(),
        song: SongId::from_uuid(LOCAL),
        qualified_at: 5_000,
    };
    assert_eq!(
        f.db.record_library_playbacks(&f.control, f.root, f.db.current_device_id(), &[request])
            .unwrap(),
        vec![true]
    );
}

#[test]
fn durable_burst_survives_lost_response_new_play_and_restart() {
    let mut f = playback_fixture();
    let pass = f.initial();
    let before = f.io();
    let device = f.db.current_device_id();
    for i in 1..=5 {
        let favorite = PortableRecord::Favorite(FavoriteRecord {
            song_uuid: LOCAL,
            revision: Revision::from_u64(i),
            updated_by_device_id: device,
            hlc: HybridLogicalClock::new(i, 0),
            is_favorite: i % 2 == 1,
            favorited_at: Some(i),
        });
        let mut receipt = f.batch(vec![favorite, f.playlist(&format!("mix-{i}"))]);
        receipt.origin = ChangeOrigin::LocalEdit;
        f.control
            .durability()
            .unwrap()
            .commit(f.root, &receipt)
            .unwrap();
    }
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    save_play(&f);
    save_play(&f);
    assert_eq!(f.io().2, before.2);
    pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(pass.state().candidates.len(), 3);
    let seq = f
        .control
        .durability()
        .unwrap()
        .persisted_head_sequence(f.root)
        .unwrap();
    assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 3);
    assert_eq!(
        f.control
            .durability()
            .unwrap()
            .persisted_head_sequence(f.root)
            .unwrap(),
        Some(seq.unwrap() + 1)
    );
    let covered = ids(&pass.state().writer);
    assert_eq!(covered.len(), 3);
    let publisher = Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    };
    f.store.0.lock().unwrap().lose_response = true;
    assert!(pass.publish(&f.journal(), &publisher, &covered).is_err());
    assert_eq!(f.io().2, before.2 + 6);
    assert!(f
        .journal()
        .recover()
        .unwrap()
        .unwrap()
        .writer
        .frozen()
        .is_some());
    save_play(&f);
    let roots = f.store.0.lock().unwrap().publications;
    f.reopen();
    let mut pass = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(
        pass.catalog().get(ObjectKey::uuid(Kind::Favorite, SONG)),
        Some(&Record::Favorite {
            song_id: SONG,
            liked: true
        })
    );
    assert_eq!(
        pass.catalog().get(ObjectKey::uuid(Kind::Playlist, LIST)),
        Some(&fixture::list("mix-5"))
    );
    let key = ObjectKey::uuid(Kind::Statistics, SONG);
    assert_eq!(pass.catalog().get(key), Some(&stats(SONG, A, 2)));
    assert!(pass.state().writer.frozen().is_none());
    assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 1);
    assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 0);
    assert_eq!(pass.state().writer.pending()[0].local, stats(SONG, A, 3));
    let covered = ids(&pass.state().writer);
    let publisher = Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    };
    let pass = pass.publish(&f.journal(), &publisher, &covered).unwrap();
    assert_eq!(pass.catalog().get(key), Some(&stats(SONG, A, 3)));
    assert_eq!(f.io().2, before.2 + 8);
    assert_eq!(f.store.0.lock().unwrap().publications, roots + 1);
    assert!(!pass.has_pending());
}

#[test]
fn successive_admissions_before_publication_add_only_new_sessions() {
    let f = playback_fixture();
    let device = f.db.current_device_id();
    let mut pass = f.initial();
    for count in [2, 4, 6] {
        save_play(&f);
        save_play(&f);
        pass = pass.refresh(&f.journal(), &f.store).unwrap();
        assert!(pass.has_pending());
        assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 1);
        assert!(pass.state().baselines.is_empty());
        assert_eq!(pass.state().writer.pending().len(), 1);
        assert_eq!(
            pass.state().writer.pending()[0].local,
            stats(SONG, A, count)
        );
        pass = Incremental::open(&f.journal(), &f.store).unwrap();
        assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 0);
    }
}

#[test]
fn lost_receipt_skips_only_already_applied_peer_counts() {
    use echo_core::domain::library::PlayStatsRecord;
    for peer_advanced in [false, true] {
        let mut f = playback_fixture();
        let pass = f.initial();
        let device = f.db.current_device_id();
        f.publish(vec![stats(SONG, B, 10).into()]);
        let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
        assert!(pass
            .apply_next(&f.journal(), |_, _| {
                Ok(Some(f.batch(vec![PortableRecord::PlayStats(
                    PlayStatsRecord {
                        song_uuid: LOCAL,
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc: HybridLogicalClock::new(1, 0),
                        by_device: [(B, 10)].into(),
                    },
                )])))
            })
            .unwrap());
        save_play(&f);
        pass = pass.refresh(&f.journal(), &f.store).unwrap();
        assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 1);
        let covered = ids(&pass.state().writer);
        let publisher = Publisher {
            installation: f.journal().installation,
            store: &f.store,
            writer_id: A,
        };
        f.store.0.lock().unwrap().lose_response = true;
        assert!(pass.publish(&f.journal(), &publisher, &covered).is_err());
        save_play(&f);
        if peer_advanced {
            f.remote = Catalog::load(&f.store).unwrap();
            f.publish(vec![Record::Statistics {
                song_id: SONG,
                counters: vec![
                    Counter {
                        writer_id: A,
                        count: 1,
                    },
                    Counter {
                        writer_id: B,
                        count: 11,
                    },
                ],
            }
            .into()]);
        }
        f.reopen();
        let mut pass = Incremental::open(&f.journal(), &f.store).unwrap();
        assert!(pass.state().writer.frozen().is_none());
        assert_eq!(pass.remaining(), usize::from(peer_advanced));
        assert_eq!(pass.admit_edits(&f.journal(), device).unwrap(), 1);
        assert_eq!(pass.state().writer.pending()[0].local, stats(SONG, A, 2));
        if peer_advanced {
            let incoming = pass.incoming().unwrap().unwrap();
            assert_eq!(
                incoming.records,
                vec![Record::Statistics {
                    song_id: SONG,
                    counters: vec![
                        Counter {
                            writer_id: A,
                            count: 2
                        },
                        Counter {
                            writer_id: B,
                            count: 11
                        },
                    ]
                }]
            );
        }
    }
}
