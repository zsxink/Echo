# 对象存储同步场景追溯

本表对应已同步到正式规格 `openspec/specs/object-store-library-sync/spec.md` 的增量规格，随 change 归档保留；场景编号沿用 change 内的 OS-xx-Syy 形式。场景编号按需求及场景的出现顺序生成。命令为场景相关的验证入口，完整验收还需执行任务清单中的全部命令。真实 RustFS 命令须配置隔离测试环境。T20 的结果以 6.6 实测记录为准。

| 场景 | 名称 | 关联任务 | 验证入口 |
|---|---|---|---|
| OS-01-S01 | 首次创建与同时初始化 | 2.2、5.1 | C01、C72 |
| OS-01-S02 | 不兼容或目标发生变化 | 2.1、2.2、5.1 | C02、C72 |
| OS-01-S03 | 凭据与权限 | 2.1、2.3、5.1 | C03、C73 |
| OS-01-S04 | 停用与切库 | 5.1 | C04 |
| OS-02-S01 | 首台关机后另外两端独立恢复 | 4.3、5.3、6.1 | C05 |
| OS-02-S02 | 本地已有内容 | 3.5、4.3 | C06 |
| OS-02-S03 | 两个已有库按差异补齐 | 4.3、6.2 | C07 |
| OS-02-S04 | 首端尚未完成或预览已过期 | 3.5、4.3 | C08 |
| OS-02-S05 | 首端独占分批发布 | 4.3、6.2 | C09 |
| OS-02-S06 | 首发中途替换和删除源文件 | 4.3 | C10 |
| OS-02-S07 | 首次发布设备永久离线 | 4.3、5.2 | C11 |
| OS-02-S08 | 没有共同基线的用户资料 | 3.2、4.3 | C12 |
| OS-02-S09 | 旧备份缺乏共同基线 | 3.5、4.3 | C13 |
| OS-02-S10 | 元数据先到或部分资源缺失 | 4.3、5.3 | C14、C77 |
| OS-02-S11 | 主动全量核对 | 4.3、4.11 | C15 |
| OS-02-S12 | T14 索引命中但远端原件缺失 | 4.11、6.1 | C16、C75 |
| OS-02-S13 | T15 定向修复遇到错误或竞争 | 4.11 | C17 |
| OS-03-S01 | 写入中断 | 3.1、3.3 | C18 |
| OS-03-S02 | T02 业务发布成功但响应丢失 | 3.3 | C19 |
| OS-03-S03 | T03 未应用请求成功但响应丢失 | 3.3 | C20 |
| OS-03-S04 | T04 后继发布和重建索引后辨认终态 | 3.4 | C21 |
| OS-03-S05 | T09 等待原件时独立编辑先发布 | 3.8 | C22、C77 |
| OS-03-S06 | 并发写入与连续竞争 | 3.1、3.3 | C23 |
| OS-03-S07 | 已冻结批次出现新冲突 | 3.3、3.8 | C76 |
| OS-03-S08 | T18 原机重建与旧副本重新加入 | 3.11 | C24、C78 |
| OS-04-S01 | 离线修改歌单与喜欢 | 3.2、3.10 | C25、C12 |
| OS-04-S02 | 并发重命名与统计 | 3.2、3.7 | C26、C74 |
| OS-04-S03 | 删除与旧端复联 | 3.9 | C27 |
| OS-04-S04 | T13 离线删除与并发新增依赖 | 3.9 | C28 |
| OS-04-S05 | T16 独立歌单规范化后重名 | 3.10、5.2 | C29 |
| OS-04-S06 | T17 并发追加与重复成员重建 | 3.10 | C69 |
| OS-04-S07 | T19 艺术家封面跨库恢复与清除 | 3.12 | C30 |
| OS-05-S01 | 中断后续传 | 4.1、4.2、4.7 | C31 |
| OS-05-S02 | 上传过程中原件被改写 | 4.1、4.9 | C32 |
| OS-05-S03 | T05 下载期间本地版本变化 | 4.2 | C33 |
| OS-05-S04 | T06 目标被占用或改名后崩溃 | 4.2 | C34 |
| OS-05-S05 | 重复断网与检查点损坏 | 4.7 | C35 |
| OS-05-S06 | 非法载荷 | 1.2、4.2 | C36 |
| OS-06-S01 | 空闲与零差异 | 5.1、6.2 | C37 |
| OS-06-S02 | 大库单项修改 | 3.1、3.6、4.8、6.2 | C38、C70 |
| OS-06-S03 | 传输校验与监听不重复读文件 | 4.8 | C39 |
| OS-06-S04 | 单次上传与分段策略对照 | 4.9 | C40 |
| OS-06-S05 | 连续使用后的容量和成本 | 4.4、4.7、6.3 | C41 |
| OS-06-S06 | T20 长期分散编辑后的存储成本 | 6.6 | C42 |
| OS-06-S07 | 存储盘点与回收竞争 | 4.4、6.3 | C43 |
| OS-06-S08 | T10 清理前无法证明所有引用 | 4.4 | C44 |
| OS-06-S09 | T12 维护与旧上传及迟到删除竞争 | 4.4 | C45 |
| OS-07-S01 | 关闭新功能与旧库回归 | 1.1、5.3 | C46 |
| OS-07-S02 | 架构与边界验证 | 1.3、2.1、6.4、6.5 | C47、C71 |
| OS-08-S01 | T01 首发分批导致候选从唯一变为多个 | 3.5 | C48 |
| OS-08-S02 | 一万首同内容异 UUID 的已有库 | 3.5、6.2 | C49 |
| OS-08-S03 | 歌单出站与喜欢入站 | 3.5 | C50 |
| OS-08-S04 | 身份歧义和跨库隔离 | 3.5、4.10 | C51 |
| OS-08-S05 | T07 相同音频对应不同歌词和封面 | 4.10 | C52 |
| OS-08-S06 | T08 共享原件的解除引用与独立替换 | 4.10 | C53 |
| OS-08-S07 | 内容变化与旁侧资料差异 | 3.6、4.10 | C54 |
| OS-09-S01 | 固定分片与有限溢出 | 3.1 | C55 |
| OS-09-S02 | 连续编辑只保存必要的共同基线 | 3.4、3.6 | C56 |
| OS-09-S03 | 连续播放和批量编辑 | 3.7、6.3 | C57 |
| OS-09-S04 | 统计未发完便退出 | 3.7、5.1 | C58 |
| OS-09-S05 | 跨多个版本追平 | 3.6 | C59 |
| OS-09-S06 | 远端未变但本地有待办 | 3.6、3.8 | C60 |
| OS-09-S07 | 应用一半重启 | 3.4、3.6 | C61 |
| OS-10-S01 | 两端同时导入相同新歌曲 | 4.5、4.6 | C62 |
| OS-10-S02 | 两个批次反向上传相同资源 | 4.5、4.6 | C63 |
| OS-10-S03 | T11 原件上传成功后在目录发布前崩溃 | 4.6 | C64 |
| OS-10-S04 | 预约响应丢失与续约竞争 | 4.5 | C65 |
| OS-10-S05 | 持有者崩溃与迟到请求 | 4.5 | C66 |
| OS-10-S06 | 资源已去重但目录同时发布 | 4.6 | C67、C77 |
| OS-10-S07 | 预约遇到维护或停用 | 4.5、5.1 | C68 |

## 命令索引

| 编号 | 命令 |
|---|---|
| C01 | `cargo test -p echo-desktop --test object_store_backend initial_scope_bootstraps_empty_remote_and_confirms_scope` |
| C02 | `cargo test -p echo-desktop --test object_store_backend capabilities_reflect_configured_credentials_and_active_library` |
| C03 | `cargo test -p echo-desktop --test object_store_runtime credentials_are_reference_only_redacted_and_scope_separated` |
| C04 | `cargo test -p echo-desktop --test object_store_runtime active_library_switch_invalidates_late_callbacks_and_new_library_state` |
| C05 | `cargo test -p echo-desktop --test object_store_three_clients -- --ignored` |
| C06 | `cargo test -p echo-core --test object_store_join same_name_different_content_downloads_to_safe_new_path` |
| C07 | `cargo test -p echo-core --test object_store_join large_merge_counts_cancel_and_origin_next_round` |
| C08 | `cargo test -p echo-desktop --test object_store_backend initial_scope_confirm_reports_stale_when_scope_version_or_evidence_changes` |
| C09 | `cargo test -p echo-core --test object_store_join t01_initial_batching_defers_link_until_completion_and_preserves_edits` |
| C10 | `cargo test -p echo-core --test object_store_join initial_scope_updates_after_replacement_and_finalized_deletion` |
| C11 | `cargo test -p echo-core --test object_store_join another_device_cannot_take_over_initial_publish_and_keeps_local_edits` |
| C12 | `cargo test -p echo-core --test object_store_merge no_action_differs_from_an_explicit_unlike` |
| C13 | `cargo test -p echo-core --test object_store_join unverified_backup_requires_review_without_resurrecting_old_ids` |
| C14 | `cargo test -p echo-core --test object_store_join empty_restore_handles_missing_remote_original_and_history_tombstone` |
| C15 | `cargo test -p echo-core --test object_store_join full_check_and_targeted_repair_inspection_are_read_only` |
| C16 | `cargo test -p echo-core --test object_store_join consumer_retains_404_failure_and_retries_after_rotated_repair` |
| C17 | `cargo test -p echo-core --test object_store_repair_faults` |
| C18 | `cargo test -p echo-core --test object_store_catalog half_written_tree_is_invisible_and_only_one_root_can_win` |
| C19 | `cargo test -p echo-core --test object_store_retry t02_applied_wins_and_response_is_lost` |
| C20 | `cargo test -p echo-core --test object_store_retry t03_not_applied_wins_and_response_is_lost` |
| C21 | `cargo test -p echo-core --test object_store_recovery sql_rebuild_and_foreign_installations_diverge_after_the_hundredth_receipt_is_replaced` |
| C22 | `cargo test -p echo-core --test object_store_retry t09_waiting_for_audio_releases_independent_edits_without_consuming_an_extra_number` |
| C23 | `cargo test -p echo-core --test object_store_retry bounded_jittered_retries_leave_one_frozen_batch` |
| C24 | `cargo test -p echo-core --test object_store_recovery sql_rebuild_and_foreign_installations_diverge_after_the_hundredth_receipt_is_replaced` |
| C25 | `cargo test -p echo-core --test object_store_merge three_clients_converge_by_append_writer_and_id_and_keep_duplicate_evidence` |
| C26 | `cargo test -p echo-core --test object_store_merge counters_take_per_writer_max_even_when_both_replay_a_stale_baseline` |
| C27 | `cargo test -p echo-core --test object_store_merge deletion_first_retains_stale_lyrics_and_member_and_never_recreates_identity` |
| C28 | `cargo test -p echo-core --test object_store_merge lost_race_fences_old_batch_and_rechecks_membership` |
| C29 | `cargo test -p echo-core --test object_store_recovery name_collision_keeps_each_cover_and_members_until_checked_rename` |
| C30 | `cargo test -p echo-core --test object_store_identity t19_shared_original_rebuilds_local_identity_and_thumbnail_then_clear_survives_replay` |
| C31 | `cargo test -p echo-object-store --test transfer_checkpoints persisted_prefix_survives_restart_and_completion_cleans_temp_residue` |
| C32 | `cargo test -p echo-object-store --test transfer_checkpoints source_change_discards_old_checkpoint_and_remote_upload` |
| C33 | `cargo test -p echo-core --test object_store_receive t05_edit_unbind_and_root_switch_leave_verified_download_unapplied` |
| C34 | `cargo test -p echo-core --test object_store_receive t06_rename_without_receipt_only_resumes_with_ownership_and_preconditions` |
| C35 | `cargo test -p echo-object-store --test transfer_checkpoints damaged_receipt_or_prefix_redoes_only_that_file` |
| C36 | `cargo test -p echo-core --test object_store_protocol reject_unknown_duplicate_or_private_fields_and_unsafe_paths` |
| C37 | `cargo test -p echo-desktop --test object_store_runtime idle_runtime_has_no_polling_and_events_start_single_rounds` |
| C38 | `cargo test -p echo-core --test object_store_catalog zero_difference_uses_one_request_and_equivalent_edits_write_no_pages` |
| C39 | `cargo test -p echo-core --test object_store_receive trusted_evidence_reused_by_watcher_without_audio_reads` |
| C40 | `cargo test -p echo-object-store --test upload_thresholds -- --ignored` |
| C41 | `node scripts/verify/object-store-budget.mjs --scenario sustained --runs 3` |
| C42 | `node scripts/verify/object-store-budget.mjs --scenario long-lived --commits 10000 --page-kib 32,64,128,256 --runs 3` |
| C43 | `cargo test -p echo-core --test object_store_maintenance_inventory orphan_kinds_are_candidates_and_costs_are_counted` |
| C44 | `cargo test -p echo-object-store --test maintenance omitted_page_missing_page_and_head_404_fail_preflight_with_zero_deletes` |
| C45 | `cargo test -p echo-object-store --test maintenance interrupted_cleanup_late_upload_and_late_delete_cannot_touch_new_references` |
| C46 | `cargo test -p echo-desktop --test object_store_offline legacy_local_library_without_sync_keeps_search_playback_and_edits` |
| C47 | `cargo test --workspace --test arch` |
| C48 | `cargo test -p echo-core --test object_store_identity t01_partial_unique_match_cannot_attach_and_the_second_batch_makes_it_ambiguous` |
| C49 | `node scripts/verify/object-store-budget.mjs --scenario overlap --overlap-songs 10000 --runs 3` |
| C50 | `cargo test -p echo-core --test object_store_identity accepted_identity_round_trips_members_and_favorites_after_projection_loss` |
| C51 | `cargo test -p echo-desktop --test object_store_backend identity_ambiguity_lists_candidates_and_resolves_selected_mapping` |
| C52 | `cargo test -p echo-core --test object_store_identity t07_presentation_applier_isolates_identity_and_rebuilds_by_identity` |
| C53 | `cargo test -p echo-core --test object_store_identity t08_cleanup_waits_for_last_reference_and_preserves_mismatched_bytes` |
| C54 | `cargo test -p echo-core --test object_store_incremental lyrics_only_rename_and_external_tags_require_only_the_new_originals` |
| C55 | `cargo test -p echo-core --test object_store_catalog splitting_only_rewrites_the_original_range_and_its_index` |
| C56 | `cargo test -p echo-core --test object_store_recovery offline_edits_keep_first_baseline_and_only_move_the_candidate_receipt` |
| C57 | `cargo test -p echo-core --test object_store_batching two_writers_each_play_one_thousand_times_in_each_layout` |
| C58 | `cargo test -p echo-desktop --test object_store_runtime exit_timeout_is_bounded_and_next_launch_finishes_pending_work` |
| C59 | `cargo test -p echo-core --test object_store_incremental jumps_v100_to_v105_after_old_member_pages_are_collected` |
| C60 | `cargo test -p echo-core --test object_store_incremental unchanged_head_still_sends_a_local_rename_then_reuses_the_warm_tree` |
| C61 | `cargo test -p echo-core --test object_store_incremental interrupted_apply_skips_the_accepted_page_even_after_losing_sqlite` |
| C62 | `cargo test -p echo-object-store --test concurrent_import two_devices_import_same_song_upload_once_and_share_identity` |
| C63 | `cargo test -p echo-object-store --test concurrent_import reverse_batches_release_each_original_before_the_next_digest` |
| C64 | `cargo test -p echo-object-store --test concurrent_import crash_after_completion_record_reuses_record_and_publishes_after_restart` |
| C65 | `cargo test -p echo-object-store --test upload_claims lost_renewal_response_is_adopted_from_readback` |
| C66 | `cargo test -p echo-object-store --test upload_claims expired_holder_late_multipart_part_is_rejected_and_only_own_upload_aborted` |
| C67 | `cargo test -p echo-object-store --test concurrent_import both_devices_freeze_new_identity_then_second_rebinds_after_first_publishes` |
| C68 | `cargo test -p echo-object-store --test upload_claims maintenance_during_transfer_abandons_old_claim_without_upload` |
| C69 | `cargo test -p echo-core --test object_store_recovery tied_appends_survive_rebuild_and_observed_remove_rejects_old_pages` |
| C70 | `node scripts/verify/object-store-budget.mjs --scenario initial --songs 50000 --runs 3` |
| C71 | `pnpm verify:governance` |
| C72 | `cargo test -p echo-object-store --test conditions` |
| C73 | `cargo test -p echo-object-store --test endpoint` |
| C74 | `cargo test -p echo-core --test object_store_merge independent_playlist_changes_merge_and_cover_clear_is_a_real_value` |
| C75 | `cargo test -p echo-core --test object_store_repair` |
| C76 | `cargo test -p echo-core --test object_store_retry conflicting_batch_is_terminated_before_releasing_an_independent_edit` |
| C77 | `cargo test -p echo-core --test object_store_import races::` |
| C78 | `cargo test -p echo-core --test object_store_recovery copied_library_can_reissue_a_reviewed_playlist_as_a_fresh_edit_only_once` |
