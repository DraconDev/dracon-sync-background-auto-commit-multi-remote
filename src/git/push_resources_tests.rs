use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

#[tokio::test]
async fn mirror_commands_share_fleet_slots_and_cancellation_removes_a_waiter() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    let repo = root.path();
    TEST_ADMISSION
        .scope(Arc::new(Semaphore::new(2)), async {
            sized_publication(
                true,
                background_pushes(async {
                    let hold = || command(repo, &["push"], std::future::pending::<Result<()>>());
                    let mut github = Box::pin(hold());
                    let mut gitlab = Box::pin(hold());
                    assert!(futures::poll!(&mut github).is_pending());
                    assert!(futures::poll!(&mut gitlab).is_pending());
                    assert_eq!(publication_admission().available_permits(), 0);
                    let mut queued = Box::pin(command(repo, &["push"], async { Ok(()) }));
                    assert!(futures::poll!(&mut queued).is_pending());
                    drop(queued);
                    assert_eq!(
                        crate::daemon::scheduler_evidence::publication_waiters_for_fixture(repo),
                        0
                    );

                    let mut next = Box::pin(command(repo, &["push"], async { Ok(()) }));
                    assert!(futures::poll!(&mut next).is_pending());
                    drop(github);
                    next.await.unwrap();
                    assert_eq!(publication_admission().available_permits(), 1);
                    drop(gitlab);
                }),
            )
            .await;
        })
        .await;
}

#[tokio::test]
async fn a_queued_heavy_push_leaves_one_slot_local_work_free() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    let repo = root.path();
    let local = Arc::new(Semaphore::new(1));
    TEST_ADMISSION
        .scope(Arc::new(Semaphore::new(2)), async {
            let mut active = Box::pin(background_pushes(command(
                repo,
                &["push"],
                std::future::pending::<Result<()>>(),
            )));
            assert!(futures::poll!(&mut active).is_pending());
            let permit = local.clone().acquire_owned().await.unwrap();
            let waiting_repo = tempfile::tempdir().unwrap();
            std::fs::create_dir(waiting_repo.path().join(".git")).unwrap();
            let mut queued = Box::pin(with_local_work(
                local.clone(),
                permit,
                push_phase(command(waiting_repo.path(), &["push"], async { Ok(()) })),
            ));
            assert!(futures::poll!(&mut queued).is_pending());
            assert_eq!(
                crate::daemon::scheduler_evidence::publication_waiters_for_fixture(
                    waiting_repo.path()
                ),
                1
            );
            let unrelated_commit = local.clone().try_acquire_owned().unwrap();
            drop(active);
            // Publication ends, but the outer worker still needs local capacity.
            assert!(futures::poll!(&mut queued).is_pending());
            assert_eq!(publication_admission().available_permits(), 2);
            drop(unrelated_commit);
            queued.await.unwrap();
            assert_eq!(local.available_permits(), 1);
        })
        .await;
}

#[tokio::test]
async fn local_refresh_is_bounded_and_leaves_publication_yielded() {
    let local = Arc::new(Semaphore::new(1));
    let permit = local.clone().acquire_owned().await.unwrap();
    with_local_work(local.clone(), permit, async {
        push_phase(async {
            assert_eq!(local.available_permits(), 1);
            local_phase(|| false, async {
                assert_eq!(local.available_permits(), 0);
                assert_eq!(
                    local_phase(|| false, async {
                        assert_eq!(local.available_permits(), 0);
                        Ok(())
                    })
                    .await?,
                    Some(())
                );
                Ok(())
            })
            .await?;
            assert_eq!(
                local.available_permits(),
                1,
                "refresh must not retain local admission during upload"
            );
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(local.available_permits(), 0);
    })
    .await;
    assert_eq!(local.available_permits(), 1);
}

#[tokio::test]
async fn cancelled_local_refresh_drops_work_before_releasing_its_capacity() {
    struct ObserveDrop {
        semaphore: Arc<Semaphore>,
        dropped_while_admitted: Arc<AtomicBool>,
    }
    impl Drop for ObserveDrop {
        fn drop(&mut self) {
            self.dropped_while_admitted
                .store(self.semaphore.available_permits() == 0, Ordering::SeqCst);
        }
    }
    let local = Arc::new(Semaphore::new(1));
    let permit = local.clone().acquire_owned().await.unwrap();
    with_local_work(local.clone(), permit, async {
        push_phase(async {
            let observed = Arc::new(AtomicBool::new(false));
            let semaphore = local.clone();
            let dropped_while_admitted = observed.clone();
            let mut first = Box::pin(local_phase(|| false, async move {
                let _guard = ObserveDrop {
                    semaphore,
                    dropped_while_admitted,
                };
                std::future::pending::<()>().await;
                Ok(())
            }));
            assert!(matches!(futures::poll!(first.as_mut()), Poll::Pending));
            assert_eq!(local.available_permits(), 0);
            let mut second = Box::pin(local_phase(|| false, async { Ok(()) }));
            assert!(matches!(futures::poll!(second.as_mut()), Poll::Pending));
            drop(first);
            assert!(observed.load(Ordering::SeqCst));
            second.await?;
            assert_eq!(local.available_permits(), 1);
            Ok(())
        })
        .await
        .unwrap();
    })
    .await;
    assert_eq!(local.available_permits(), 1);
}

#[tokio::test]
async fn new_refreshes_defer_under_pressure_without_cancelling_admitted_work() {
    let local = Arc::new(Semaphore::new(1));
    let outer = local.clone().acquire_owned().await.unwrap();
    with_local_work(
        local.clone(),
        outer,
        push_phase(async {
            let held = std::cell::Cell::new(false);
            let blocked = || held.get();
            let (finish, started) = tokio::sync::oneshot::channel();
            let mut admitted = Box::pin(local_phase(blocked, async {
                started.await?;
                Ok("finished")
            }));
            assert!(futures::poll!(&mut admitted).is_pending());
            assert_eq!(local.available_permits(), 0);

            let must_not_run =
                || local_phase(blocked, async { anyhow::bail!("started under hold") });
            let mut waiting = Box::pin(must_not_run());
            assert!(futures::poll!(&mut waiting).is_pending());
            held.set(true);
            // A new refresh must defer even when there is no available local permit.
            assert!(matches!(
                futures::poll!(Box::pin(must_not_run()).as_mut()),
                Poll::Ready(Ok(None::<()>))
            ));
            finish.send(()).unwrap();
            assert_eq!(admitted.await?, Some("finished"));
            // A waiter woken after the hold must leave the permit untouched.
            assert_eq!(waiting.await?, None::<()>);
            assert_eq!(local.available_permits(), 1);
            held.set(false);
            assert_eq!(
                local_phase(blocked, async { Ok("resumed") }).await?,
                Some("resumed")
            );
            Ok(())
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn push_phase_restores_local_capacity_on_error_and_nested_mirror_work() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    let repo = root.path();
    let local = Arc::new(Semaphore::new(1));
    let permit = local.clone().acquire_owned().await.unwrap();
    with_local_work(local.clone(), permit, async {
        assert_eq!(local.available_permits(), 0);
        let result: Result<()> = push_phase(async {
            assert_eq!(local.available_permits(), 1);
            let (a, b) = tokio::join!(
                command(repo, &["push"], async { Ok(()) }),
                push_phase(command(repo, &["push"], async { Ok(()) })),
            );
            a.unwrap();
            b.unwrap();
            assert_eq!(
                local.available_permits(),
                1,
                "mirror completion may not reacquire the local permit early"
            );
            anyhow::bail!("injected hook failure")
        })
        .await;
        assert!(result.is_err());
        assert_eq!(
            local.available_permits(),
            0,
            "local mutation must regain its permit even after error"
        );
    })
    .await;
    assert_eq!(local.available_permits(), 1);
}

#[test]
fn repository_maintenance_is_isolated_like_pushes_and_hooks() {
    assert!(isolated_maintenance(&["gc", "--quiet"]));
    assert!(isolated_maintenance(&["repack", "-d", "-l", "-q"]));
    for other in [
        &["status"][..],
        &["commit", "-m", "gc"],
        &["count-objects", "-v"],
        &[],
    ] {
        assert!(!isolated_maintenance(other), "{other:?}");
    }
}

#[tokio::test]
async fn waiting_heavy_publishers_cannot_block_the_short_lane() {
    let root = tempfile::tempdir().unwrap();
    let make_repo = |name| {
        let repo = root.path().join(name);
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        repo
    };
    let a = make_repo("heavy-a");
    let b = make_repo("heavy-b");
    let c = make_repo("short-c");
    let d = make_repo("short-d");
    with_test_publication_lanes(
        Arc::new(Semaphore::new(2)),
        Arc::new(Semaphore::new(1)),
        background_pushes(async {
            let mut first = Box::pin(command(&a, &["push"], std::future::pending::<Result<()>>()));
            assert!(futures::poll!(&mut first).is_pending());
            let mut second = Box::pin(command(&b, &["push"], async { Ok(()) }));
            assert!(futures::poll!(&mut second).is_pending());
            let mut short = Box::pin(sized_publication(
                true,
                command(&c, &["push"], std::future::pending::<Result<()>>()),
            ));
            assert!(futures::poll!(&mut short).is_pending());
            assert_eq!(publication_admission().available_permits(), 0);
            let mut extra = Box::pin(sized_publication(
                true,
                command(&d, &["push"], async { Ok(()) }),
            ));
            assert!(
                futures::poll!(&mut extra).is_pending(),
                "never overbook the fleet"
            );
            drop(short);
            assert!(futures::poll!(&mut extra).is_ready());
            assert!(futures::poll!(&mut second).is_pending());
            drop(first);
            assert!(matches!(futures::poll!(&mut second), Poll::Ready(Ok(()))));
        }),
    )
    .await;
}

#[test]
fn seeded_warden_hook_is_ordinary_but_foreign_chain_is_heavy() {
    let root = tempfile::tempdir().unwrap();
    let hook = root.path().join("pre-push");
    assert!(ordinary_hook(&hook));
    std::fs::write(
        &hook,
        "#!/bin/sh\n# dracon-warden-managed-hook-v2\nDRACON_FOREIGN_HOOK=''\n",
    )
    .unwrap();
    assert!(ordinary_hook(&hook));
    std::fs::write(
        &hook,
        "#!/bin/sh\n# dracon-warden-managed-hook-v2\nDRACON_FOREIGN_HOOK=/hooks/foreign\n",
    )
    .unwrap();
    assert!(!ordinary_hook(&hook));
    std::fs::write(&hook, "#!/bin/sh\nnpm run test\n").unwrap();
    assert!(!ordinary_hook(&hook));
}

fn repo_with_foreign_hook() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".git/hooks")).unwrap();
    std::fs::write(
        root.path().join(".git/hooks/pre-push"),
        "#!/bin/sh\nnpm run test\n",
    )
    .unwrap();
    root
}

#[tokio::test]
async fn measured_quick_pushes_move_a_custom_hook_repo_to_the_short_lane() {
    let root = repo_with_foreign_hook();
    let repo = root.path();
    let key = crate::git::sync_lease::repository_identity(repo).unwrap();
    let quick = Duration::from_secs(4);
    for _ in 0..PUBLICATION_SAMPLES {
        assert_ne!(measured_quick(&key), Some(true), "needs a full window");
        record_publication_time(&key, quick);
    }
    assert!(short_publication(repo, MEASURED_SHORT_AHEAD).await);
    assert!(!short_publication(repo, MEASURED_SHORT_AHEAD + 1).await);
    // One slow push is enough to leave; a full quick window is needed to return.
    record_publication_time(&key, SLOW_PUBLICATION * 2);
    for _ in 0..PUBLICATION_SAMPLES {
        assert!(!short_publication(repo, 1).await);
        record_publication_time(&key, quick);
    }
    assert!(short_publication(repo, 1).await);
}

#[tokio::test]
async fn only_successful_quick_pushes_count_as_evidence() {
    let root = repo_with_foreign_hook();
    let repo = root.path();
    let key = crate::git::sync_lease::repository_identity(repo).unwrap();
    with_test_publication_lanes(
        Arc::new(Semaphore::new(2)),
        Arc::new(Semaphore::new(1)),
        background_pushes(async {
            for _ in 0..PUBLICATION_SAMPLES {
                let failed: Result<()> =
                    command(repo, &["push"], async { anyhow::bail!("rejected") }).await;
                assert!(failed.is_err());
            }
            assert_eq!(measured_quick(&key), None);
            let mut cancelled = Box::pin(command(
                repo,
                &["push"],
                std::future::pending::<Result<()>>(),
            ));
            assert!(futures::poll!(&mut cancelled).is_pending());
            drop(cancelled);
            assert_eq!(measured_quick(&key), None);
            for _ in 0..PUBLICATION_SAMPLES {
                command(repo, &["push"], async { Ok(()) }).await.unwrap();
            }
            assert_eq!(measured_quick(&key), Some(true));
        }),
    )
    .await;
}

#[test]
fn a_slow_cancelled_push_is_still_evidence() {
    let key = std::path::PathBuf::from("/fixture/slow-cancelled-push");
    drop(PublicationTimer {
        key: Some(key.clone()),
        started: Instant::now().checked_sub(SLOW_PUBLICATION * 2).unwrap(),
        succeeded: false,
    });
    assert_eq!(measured_quick(&key), Some(false));
}
