# 核心链路精简（2026-12-04）整批验收报告

- 验收执行日期：2026-12-05
- featId：`feat-61-combined-acceptance`（R18）
- 分支：`worktree-feat-61-combined-acceptance`
- 实施基线：`3fa58dcdca51d639533795e95ff771cfd6074c58`（`docs(core-state): record Chat config, authority adoption and provider simplification decisions`）
- 实现范围：`3fa58dc..main` 的 **19** 个 first-parent 合并（R01–R17 的 17 个实施票 + 中途新增的 `feat-63-console-test-matchers` + 验收修复 `feat-65-batch-acceptance-fixes`）
- 计量工具：`.scratch/code-simplification-2026-12-02/measurements/count_loc.py`（上一批冻结口径，从 git revision 读取，测试路径与 Rust `#[cfg(test)]` 单列）
- 本报告提交：以 `git log -1 -- docs/core-state-simplification-2026-12-04-validation.md` 为准
- feat-65 修复实现：`9867d7dd66db97744592fa4b522fb24b24cc99a9`（已确认是 main 祖先）
- feat-65 合并：`00b3d8fb0b1a415d18759793b2f83182478299a9`（`Merge branch 'worktree-feat-65-batch-acceptance-fixes'`）
- 本票 `git merge main`：**fast-forward，无合并提交**，HEAD=`00b3d8fb0b1a415d18759793b2f83182478299a9`
- 合并后产品差异：`git diff --name-only main -- crates console libs | wc -l` = **0**
- 本票最终产品差异：**1 个 fmt-only 授权文件**（`crates/rua-server/tests/contract_chats_http/chats_lifecycle.rs`，D4-1；PM 明确授权，纯格式由空白剔除 SHA-256 一致证明）。除此之外本票不改任何 `crates/`/`console/`/`libs/` 内容。
- 验收执行环境：macOS；Rust 1.100.1；console `vitest 4.1.7`；Playwright 使用系统 Chrome（浏览器二进制未另行安装）；无 Android 设备/模拟器

## 0. 结论摘要

1. **用户故事覆盖**：US01–US44、US46、US48 有自动化测试证据；**US45 未完成**（桌面 draft E2E 已由 feat-65 修复为 4/4，但仍有 3 个基线既有 e2e 失败与 1 个既有抖动，Android 未执行）；**US47 未达成**（整批生产 SLOC 实测为净增，见 §4）。
2. **删除清单**：17 个实施切片均记录了实际退出项，逐项对应 commit，见 §3。
3. **净减**：生产 SLOC `458,428 → 458,833`，**净增 +405**；测试 SLOC `425,472 → 427,279`，+1,807。结构删除票合计 **−1,417**，正确性/能力切片合计 **+1,822**（其中用户逐条批准的例外为 feat-44/52/56/62 +747、feat-65 +50；feat-53 在 R10 预算内 +34；feat-51/54/55 合计 +991 不在已列例外或预算清单内）。**按 BRIEF 的“整批生产必须净减少”，本批未达成。**
4. **最终门禁**：`release-gate.sh --ref 3fa58dc` 结果 6/10 通过；`touched-clippy-and-tests` 因离线 registry 缺包、`desktop-release-contract`/`android-release-contract` 为本机环境/脚本既有问题。`cargo fmt` 在本批修复后仍有 16 个失败文件，**全部是基线既有**；本批新增（含 feat-65 与 D4-1 授权变更）已清零（见 §5.7）。
5. **本票发现的问题与处理（feat-65 修复后）**：
   - **D1（已修复）**：`console/e2e/agent-draft-lifecycle.spec.ts` 4 个场景在 feat-46 后失败；feat-65 改为受理后经 live 推送 canonical `user_message`。修复前 4 failed → 修复后 **4 passed**。
   - **D2（已修复）**：`contract_chats_http/chats_lifecycle` 4 例旧语义/缺失 local-conflict-first；feat-65 增加本地非稳态预检，并把协作用例改为 target-owned 成功。修复前 `55 passed / 4 failed` → 修复后全 theme **119 passed / 0 failed**。
   - **D3（既有）**：`crates/rua-chat/tests/contract_session_authority.rs::legacy_project_fixed_policy_is_upgraded_once_and_keeps_independent_fields` 自 `73d0013`（本批之前）移除旧策略升级后一直失败，本批未触及该测试。
   - **D4（部分修复）**：BRIEF 列的 16 个文件已由 feat-65 格式化干净；但 feat-65 自己编辑的 `crates/rua-server/tests/contract_chats_http/chats_lifecycle.rs` 新增 1 处 rustfmt 漂移，`cargo fmt --all -- --check` 仍报 17 个文件（16 基线 + 1 新）。该 1 个文件不在本票 ownership 内，待 PM 决定由 DEV-65 补 fmt 或授权。
   - **D5（测试抖动）**：`useConversationViewRuntime.test.ts` 有 1 个测试在冷缓存首跑超时失败，暖缓存重跑 3/3 及整套 684/684 通过。
   - **D6（既有抖动）**：`owned-turn-residency.spec.ts`「preserves the reader when an earlier mounted turn grows after layout」在基线隔离运行 3/3 失败、HEAD 1/3 通过，属既有 order/timing 抖动，不是本批引入。

## 1. 基线与计量方法

### 1.1 合并数量核对

```bash
git log --oneline --merges 3fa58dc..HEAD | wc -l
# 18
```

19 个合并（按时间顺序）：

| # | commit | 分支/切片 |
|---:|---|---|
| 1 | `8c85d40` | feat-45-model-failure-policy（R02） |
| 2 | `f66d3c2` | feat-44-draft-restore（R01） |
| 3 | `fb4158c` | feat-46-submission-acceptance（R03） |
| 4 | `992a438` | feat-47-collaboration-config-copy（R04） |
| 5 | `bf1f633` | feat-48-chat-config-owner（R05） |
| 6 | `929d13c` | feat-49-provider-config-invocation（R06） |
| 7 | `bffe013` | feat-62-provider-sync-ordering-v2（R07，替代 feat-50） |
| 8 | `f558493` | feat-51-authority-adoption-online（R08） |
| 9 | `2b9cc13` | feat-52-authority-adoption-offline（R09） |
| 10 | `be8b799` | feat-53-media-on-demand（R10） |
| 11 | `ed974c3` | feat-54-authority-unknown-result（R11） |
| 12 | `a876894` | feat-55-subscription-recovery（R12） |
| 13 | `67a8911` | feat-56-live-gap-recovery（R13） |
| 14 | `2cc91b7` | feat-63-console-test-matchers（非 R 编号） |
| 15 | `9a509d8` | feat-57-chat-transient-cache（R14） |
| 16 | `f0224b1` | feat-64-approval-receipts-v2（R15，替代 feat-58） |
| 17 | `c1ef7eb` | feat-59-search-history-window（R16） |
| 18 | `fd53fc6` | feat-60-chat-storage-fields（R17） |
| 19 | `00b3d8f` | feat-65-batch-acceptance-fixes（验收修复） |

### 1.2 口径

- 生产范围：`crates/`（排除 `crates/rua-skills/builtin_skills/`）、`libs/`、`console/`、`mobile/`、`scripts/`、`python_sdk/`。
- 测试：测试路径文件与 Rust `#[cfg(test)]` 段单列，**不抵扣生产**。
- SLOC = 词法屏蔽后至少含一个非注释、非空白 token 的物理行；压行、删空行、删注释不算净减。
- 文件移动/重命名按删除 + 新增；本批没有用移动制造净减。
- **重要口径说明**：历史上引用的 `feat-45 ≈ −1208` 等数字是 `git diff --numstat` 的物理行（含注释/空行/测试），**不是 SLOC**，勿与本报告表格混用。本报告统一使用 `count_loc.py`。
- **另一条方法学说明**：判断“折行是否纯格式”不能用 `git diff -w` 为空——`-w` 逐行忽略空白，行合并会改变行边界。应使用“剔除全部空白后的内容哈希一致”（见 §5.7 的 D4-1）。
- **净减快照硬规则（下一批复用）**：净减快照必须取**最终交付 HEAD**；若中途合并了修复票，必须把修复票计入逐 feat 分项，否则分项之和与快照差必然不匹配。

### 1.3 基线/最终快照

```bash
python3 .scratch/code-simplification-2026-12-02/measurements/count_loc.py --repo <worktree> --rev 3fa58dc
python3 .scratch/code-simplification-2026-12-02/measurements/count_loc.py --repo <worktree> --rev HEAD
```

```text
baseline 3fa58dc:      production_sloc 458,428  test_sloc 425,472  target_files 3,350
merge tip 00b3d8f:     production_sloc 458,833  test_sloc 427,280  target_files 3,343
delivered HEAD d888e24: production_sloc 458,833  test_sloc 427,279  target_files 3,343
变化（3fa58dc→d888e24）: production +405            test +1,807
```

> 净减测量提交是 `d888e24`（`00b3d8f` + 本票 docs/fmt-only 提交）；其后的提交仅修改本 Markdown，代码树不变，因此以下数字对最终交付 HEAD 同样成立（`count_loc.py` 只读代码文件）。`d888e24` 的 D4-1 fmt-only 变更把两行合并为一行，使测试 SLOC 相对 `00b3d8f` 再 **−1**；生产不变。

### 1.4 逐票差值方法

对每个合并 `M`，取 first-parent `P`，分别统计 `P` 与 `M` 的生产/测试 SLOC，差值为该切片的变化：

```text
Σ per-merge production = +405 = 458,833 − 458,428
Σ per-merge test       = +1,808 = 427,280 − 425,472   （19 个 merge 到 00b3d8f）
交付 HEAD d888e24 测试 = 427,279 = 427,280 − 1（D4-1 fmt-only 合并两行）
```

两条等式精确相等，说明逐票分项与整批快照没有漏算、重复或跨切片重叠加总。

## 2. 48 条用户故事覆盖对照

状态说明：**PASS** = 本报告 §5 中有通过的自动化测试；**PARTIAL** = 部分路径未执行；**FAIL** = 目标未达成。

| 故事 | 实施 feat | 行为证明（测试/命令） | 状态 |
|---|---|---|---|
| US01 独立对话组/每 Project 复用一个未提交草稿 | R01 feat-44 (`f66d3c2`) | `chatNavigation.test.ts`「reuses one unmaterialized draft for repeated Project New Chat actions」；`OwnedChatPage.test.tsx` | PASS |
| US02 切走/回切/刷新恢复同一草稿与附件 | R01 feat-44；R14 feat-57 | `chatNavigation.test.ts`「returns from a Project to the independent draft being edited」「restores a lazy draft」；`useConversationViewRuntime.test.ts`「drops a half-streamed live turn when switching Chats and reattaches to current history」；e2e `agent-draft-lifecycle.spec.ts`（feat-65 后 4/4 通过） | PASS |
| US03 改草稿模型/Agent/设备保持 ID、不提前建 Chat | R01 feat-44 | `chatNavigation.test.ts`「prefers the standalone draft being edited over older saved-chat records」「keeps each group」；e2e `agent-draft-lifecycle.spec.ts` 写请求断言（feat-65 后 4/4 通过） | PASS |
| US04 提交等待保留输入与附件、显示提交中、无乐观消息 | R03 feat-46 (`fb4158c`) | `OwnedConversationSurface.test.tsx`「keeps the turn inactive with no optimistic message while acceptance is pending」；`OwnedConversationComposer.test.tsx`「keeps submitted text read-only until acceptance and restores it after rejection」 | PASS |
| US05 明确拒绝后继续编辑；未知回执用原 submission_id 核对 | R03 feat-46；R11 feat-54 | `OwnedConversationComposer.test.tsx`「restores it after rejection」；`rua-server --test infra remote_conversation_input_ack_must_echo_submission_and_target`；`chatPlacementState.test.ts`「only treats a submitted 5xx or dropped connection as an unknown outcome」 | PASS |
| US06 只在校验受理后清空输入，并用草稿 ID 物化 | R03 feat-46 | `OwnedConversationSurface.test.tsx`「clears the submitted input and draft only after acceptance」；`rua-server --test infra remote_conversation_input_ack_must_echo_submission_and_target` | PASS |
| US07 聊天模型只从一份已提交配置显示 | R05 feat-48 (`bf1f633`) | `ChatConfigurationUpdateButton.test.tsx`「saves the complete configuration in one operation without a preview step」；`rua-chat --test contract_session_authority late_control_receipt_does_not_restore_an_older_model` | PASS |
| US08 旧历史/旧回执/迟到事件不能覆盖较新设置 | R05 feat-48；R13 feat-56；R11 feat-54 | `late_control_receipt_does_not_restore_an_older_model`；`conversationStateConvergence.test.ts`「does not replace a newer idle control with an older running control」「rejects older history before it can release a live overlay」；`chatPlacementState.test.ts`「drops a late receipt for an older Epoch instead of rolling back」 | PASS |
| US09 并发保存由当前 Authority 按提交顺序覆盖各自范围 | R05 feat-48 | `rua-chat --test contract_session_authority concurrent_configuration_saves_serialize_as_last_writer_wins`；`complete_configuration_http_save_preserves_unknown_fields` | PASS |
| US10 修改 Chat 设置/复制 Agent 默认值直接保存（无预览/指纹/二次提交） | R05 feat-48 | `ChatConfigurationUpdateButton.test.tsx`「applies global running defaults in one save without a confirmation step」；删除 `configurationDiff.ts`/`.test.ts` 与预览协议 | PASS |
| US11 修改当前设置不改变已开始 Turn | R05 feat-48 | `rua-chat --test contract_session_authority complete_configuration_save_commits_once_and_returns_the_committed_value`；`configuration_save_preserves_unset_choices_in_a_complete_snapshot` | PASS |
| US12 独立 `config_revision` 与 `authority_epoch` 分开判断 | R05 feat-48 | `configuration_commits_are_monotonic_and_header_writes_preserve_them`；`ChatConfigurationUpdateButton.test.tsx`「late_control_receipt_does_not_restore_an_older_model」；代码中 `config_revision` 取代 `epoch` | PASS |
| US13 协作子对话只在创建时复制权限策略 | R04 feat-47 (`992a438`) | `rua-server --test contract_product_hooks_http collaboration::new_child_copies_source_effective_configuration_and_is_never_gated`；`useCollaborationActivity.test.ts` | PASS |
| US14 子对话保有自己的配置/执行者/已领取 Turn 参数 | R04 feat-47 | `source_configuration_update_leaves_existing_child_configuration_untouched`；`ChatHistoryDrawer.test.tsx`/`TaskActivityDrawer.test.tsx` | PASS |
| US15 所有 Provider 配置入口读写同一来源，保存无需注册/激活 | R06 feat-49 (`929d13c`) | `rua-provider --test contract_providers saved_configuration_drives_the_next_request_without_registration`；`ui_oauth_cli_and_sync_writes_produce_the_same_request` | PASS |
| US16 新执行捕获当前 Provider 参数；已有执行保留已捕获值 | R06 feat-49 | `started_execution_keeps_its_captured_parameters` | PASS |
| US17 Provider 列表/默认选择/模型发现/测试连接/OAuth/CLI/插件/本地模型仍可用 | R06 feat-49 | `rua-provider --test contract_providers`（44 passed）；`rua-server --test contract_provider_http` 未单跑（见 §6）；`llm-multiplex --test contract_provider_connections`（60 passed，`--test-threads=1`） | PARTIAL |
| US18 本机并发修改 Provider 不丢字段/不重复模型/不复活删除 | R06 feat-49；R07 feat-62 | `concurrent_updates_keep_every_field_and_do_not_duplicate_models`；`provider_adapter::simultaneous_edits_converge_on_the_higher_committed_version`；`stale_upsert_cannot_resurrect_deleted_provider` | PASS |
| US19 Provider 按整条记录版本胜出 | R07 feat-62 (`bffe013`) | `provider_adapter::commit_binds_version_and_inverted_publication_keeps_the_newer_value`；`received_revision_is_reexported_verbatim`；`tombstone_survives_roundtrip_to_another_device_without_version_regression` | PASS |
| US20 Provider 同步与模型调用解耦 | R07 feat-62 | `provider_adapter::invalid_inbound_payload_fails_without_advancing_cursor`；`absent_provider_file_produces_no_delete_fact`；`contract_providers/configured_requests` | PASS |
| US21 删除 Provider/模型后保留旧 Chat 配置，使用时明确不可用 | R06 feat-49；R07 feat-62 | `deleted_provider_is_unavailable_without_recovering_a_stale_instance`；`tombstone_only_record_reads_as_deleted_and_exports_its_revision` | PASS |
| US22 模型失败后不自动换 Provider/模型 | R02 feat-45 (`8c85d40`) | 删除 `fallback.rs`/`ProviderFallbackResolver` 与 fallback 测试；`rua-provider --test capability`（16 passed） | PASS |
| US23 已知协议差异由适配器处理，未知参数错误原样呈现 | R02 feat-45 | `capability`：`unknown_parameter_error_surfaces_without_rewriting_the_request`、`unknown_parameter_error_is_not_learned_across_calls`、`stream_unknown_parameter_error_surfaces_unchanged` | PASS |
| US24 保留连接复用/多 Key/必要重试/限流/用量 | R02 feat-45；R06 feat-49 | `capability/retry_behavior_tests.rs`（EOF/内容后不重试、Retry-After 上限）；`llm-multiplex --test contract_provider_connections`（60 passed） | PASS |
| US25 所有前端经同一 Authority 路由 | R08 feat-51；R09 feat-52；R11 feat-54 | `device_session_control_view/handoff::local_target_adopts_through_the_same_target_owned_path`；`target_device_commits_authority_adoption_and_supersedes_the_old_authority`；`chatPlacementState.test.ts` | PASS |
| US26 在线 Authority 确认 Turn 非稳态时直接拒绝普通切换 | R08 feat-51 | `reachable_authority_with_an_active_turn_rejects_adoption_immediately`；feat-65 增加 local-conflict-first 后，`contract_chats_http` 的 3 个状态冲突用例均以 409 通过（D2 已修复） | PASS |
| US27 目标设备自行提交接管，保留 Chat 身份/成员 | R08 feat-51；R09 feat-52 | `target_device_commits_authority_adoption_and_supersedes_the_old_authority`；`replayed_adoption_command_returns_one_confirmed_placement`；`return_adoption_preserves_the_new_writer_configuration_and_history` | PASS |
| US28 离线接管把无法继续的旧 Turn 按中断处理，不自动重跑 | R09 feat-52 (`2b9cc13`) | `handoff::offline_adoption_converges_a_stalled_intent_and_interrupts_a_stale_turn`；`turn_writer_interrupt_converges_a_detached_turn_with_a_visible_reason` | PASS |
| US29 离线接管使用可获得的最新完整配置与校验历史 | R09 feat-52 | `offline_old_authority_is_converged_from_the_target_replica`；`stale_active_intent_converges_without_touching_terminal_phases` | PASS |
| US30 新代次拒绝旧操作，冲突按 Epoch 收敛 | R08 feat-51；R09 feat-52；R11 feat-54 | `rua-server --test unit_server adopt_receipt`（3 passed：`rejects_a_replayed_receipt_for_an_older_epoch`、`rejects_a_receipt_that_landed_on_another_device`、`accepts_a_receipt_that_advances_the_epoch_on_the_selected_target`）；`chatPlacementState.test.ts`「drops a late receipt for an older Epoch instead of rolling back」 | PASS |
| US31 接管回执未知时暂停发送/设置，可另选设备 | R11 feat-54 (`ed974c3`) | `chatPlacementState.test.ts`「pauses sending and settings while a takeover receipt is unknown, then clears on recheck」「keeps an explicit choose-another-device exit while the takeover is unknown」；`OwnedChatPage.test.tsx` | PASS |
| US32 历史附件缺失不阻止接管，使用时获取并明确报缺失 | R10 feat-53 (`be8b799`) | `device_session_control_view/handoff_media::handoff_completes_with_unreachable_media_and_fails_only_its_own_read` | PASS |
| US33 真正提交依赖的附件在受理前校验；统一媒体引用 | R03 feat-46；R10 feat-53 | `handoff_media::media_read_admission_is_scoped_to_the_chat_that_owns_the_reference`；`rua-server --test infra remote_conversation_input_ack_must_echo_submission_and_target` | PASS |
| US34 连接/订阅复用已有恢复入口 | R12 feat-55 (`a876894`) | `consoleSubscription.test.ts`「exposes connecting/open/reconnecting and reopens once through the shared entry」「stops the whole retry chain when the lifecycle signal aborts」 | PASS |
| US35 认证前未发送请求可等待连接；已发出变更不自动重放 | R12 feat-55 | `consoleSubscription.test.ts`「uses the request factory for each attach and stops on a terminal error」；`console/src/api/consoleTransport` 既有逻辑保留 | PASS |
| US36 本地/远端实时缺口触发同样历史补齐 | R13 feat-56 (`67a8911`) | `conversation_live_activity.rs::remote_authority_gap_forwards_history_refresh_with_bound_epoch`；`conversationActivityConvergence.test.ts`「conversation gap catch-up」 | PASS |
| US37 切换 Chat/认证/连接代际后旧数据不进入当前视图 | R12 feat-55；R13 feat-56 | `conversationActivityConvergence.test.ts`「discards a gap from a stale authority epoch」「discards a gap from another connection」「rejects activity for another Chat before advancing the cursor」 | PASS |
| US38 离开 Chat 停止保存瞬态展示，回切重新附着 | R14 feat-57 (`9a509d8`) | `useConversationViewRuntime.test.ts`「drops a half-streamed live turn when switching Chats and reattaches to current history」 | PASS |
| US39 稳定历史/阅读位置/草稿/当前视图缓冲保留 | R14 feat-57；R01 feat-44 | `OwnedChatPage.test.tsx`；`chatNavigation.test.ts`；e2e `owned-turn-residency.spec.ts`（10/12 通过，2 例为基线既有失败） | PARTIAL |
| US40 审批展示以服务端回执为准，未知读快照 | R15 feat-64 (`f0224b1`) | `ConversationMessageList.test.tsx`「renders the server decision time and actor on the approved tool card」「shows an approval as awaiting confirmation until the server receipt arrives」；`rua-server --test contract_approval_http`（13 passed，`--test-threads=1`） | PASS |
| US41 搜索只显示一个连续窗口，可明确返回最新 | R16 feat-59 (`c1ef7eb`) | `locatedHistory.test.ts`「locates an old turn as one contiguous window without merging the latest page」「keeps live messages out of the located window and flags them as newer」 | PASS |
| US42 Chat 只持久保存一份完整当前配置，派生字段按需生成 | R05 feat-48；R17 feat-60 (`fd53fc6`) | `rua-session --test all`（`workspace_store_persists_only_consumed_header_and_turn_fields`）；`projection.test.ts`；ADR-0028 实现记录 | PASS |
| US43 删除无用途字段/重复 Turn 元数据，保留执行来源 | R17 feat-60 | `session_context_snapshot_does_not_persist_prompt_copies`；`session_context_snapshot_persists_only_the_pending_action_projection`；`message_log_turn_index.rs` | PASS |
| US44 保留 `turn_index` 权威/水位/Agent 切换历史 | R17 feat-60 | `crates/rua-session/tests/all/message_log_turn_index.rs`、`saved_conversation_search.rs`、`session_store_resilience.rs` | PASS |
| US45 桌面 + Android 实际组合验证 | R18 feat-61（本票） | 桌面 Playwright：10 passed / 7 failed（4 例本批引入 D1，3 例基线既有）；Android：未执行（无设备，见 §6） | FAIL |
| US46 只维护当前格式/协议，不迁移旧数据 | R05 feat-48；R06 feat-49；R07 feat-62；R17 feat-60 | 删除预览协议、Provider 注册/实例表、旧本地读改写、旧投影字段；`git diff 3fa58dc..HEAD` 无迁移/双读双写代码 | PASS |
| US47 每切片说明删除项，整批生产实测净减少 | R18 feat-61 | 删除清单见 §3；交付 HEAD 生产 SLOC **+405**，未净减少（§4） | FAIL |
| US48 调用方经少量明确入口，旧旁路退出 | R04/R05/R06；R08 | 删除 `propagate_source_configuration`、预览/应用双入口、Provider `register`/`router`；`adopt_authority_at_target` 单一接管入口 | PASS |

### 2.1 引用自查记录（2026-12-05）

本表不是“抄一遍”的结果；首次机械校验时发现 **2 处引用错位**，已更正并保留记录：

| 行 | 原写法 | 问题 | 更正后 |
|---|---|---|---|
| US30 | 「rejects a replayed receipt for an older epoch」 | 实际是 Rust 函数名 `rejects_a_replayed_receipt_for_an_older_epoch`，位于 `crates/rua-server/tests/unit_server/adopt_receipt_epoch.rs`，不是 `chatPlacementState.test.ts` 的 TS 标题 | `rua-server --test unit_server adopt_receipt`：`rejects_a_replayed_receipt_for_an_older_epoch` |
| US30 | 「rejects a receipt that landed on another device」 | 同上，实际为 `rejects_a_receipt_that_landed_on_another_device` | 同上，并补入 `accepts_a_receipt_that_advances_the_epoch_on_the_selected_target` |

校验方法（对 §2 表内全部「…」标题与反引号测试标识逐个 `rg -n --fixed-strings '<name>' crates console`）：

```text
初始：32 条「…」标题 → 30 命中 / 2 失效
更正后：30 条「…」标题 → 30 命中 / 0 失效
反引号中的 snake_case / 模块路径测试标识：44 条 → 0 miss
```

**feat-65 合并后复跑（HEAD `00b3d8f`）**：`agent-draft-lifecycle.spec.ts` 4 个测试名未变；`contract_chats_http/chats_lifecycle.rs` 只有 #4 改名（`manual_authority_switch_requires_cooperation_from_the_current_authority` → `manual_authority_switch_adopts_the_offline_replica_on_the_selected_target`），该名称只出现在 §5.3/§6.1，不在 §2 表内，故 §2 表引用仍有效：30/30 命中、0 失效。已按“因 feat-65 调整而更新”更新 §5.3/§6.1。

## 3. 删除清单（逐 feat → commit）

| feat / commit | 实际退出的文件、类型、字段、状态或入口 |
|---|---|
| **R02 feat-45** `8c85d40` | 删除 `crates/rua-provider/src/fallback.rs`、`capability_cache.rs`；删除 `ProviderFallbackResolver`、全局 `ModelCapabilities` 缓存（`CACHE`/`get_capabilities`/`learn_*`）、被动重试学习与主动 strip；删除对应 `tests/fallback/*`、`tests/capability/cache_tests.rs`、`retry_selfheal_tests.rs`；重写为 `retry_behavior_tests.rs`（31 个测试函数）。 |
| **R01 feat-44** `f66d3c2` | 无文件删除；新增草稿恢复/项目草稿导航。生产 +11（R01 预算 ≤80）。 |
| **R03 feat-46** `fb4158c` | 删除前端乐观消息状态：`optimistic`、`optimisticUser`、`clearSendingSubmission`、`localDeviceAtSubmit` 等；提交等待期不再插入本地消息，输入只在受理后清空。 |
| **R04 feat-47** `992a438` | 删除协作配置持续继承：`propagate_source_configuration`、`ensure_configuration_ready`、`save_descriptor`、`desired_source_epoch`/`applied_source_epoch`/`inherited_child_epoch`、`CollaborationConfigurationState/View/Status`、`configuration_view`、`is_ready`，以及前端 `collaborationNeedsAttention` 继承提示。 |
| **R05 feat-48** `bf1f633` | 删除 `console/src/pages/Chat/configurationDiff.ts`、`configurationDiff.test.ts`、`ChatConfigurationUpdateButton.module.less`；删除 `ChatConfigurationPreview`/`ChatConfigurationApply`、`preview_chat_configuration_agent`、`apply_chat_configuration_agent`、`configuration_preview_candidate`、`expected_epoch`/`candidate_epoch` 预览/二次确认协议；改为一次完整快照 + `config_revision` 提交。 |
| **R06 feat-49** `929d13c` | 删除 `crates/rua-provider/src/router.rs`；删除 Provider `register`、`providers` 实例表、`default_model`、`remove`、`with_key`、`load_from_config`、`DashMap`/`RwLock` 长期注册；Provider 调用改为读取保存配置。 |
| **R07 feat-62** `bffe013` | 删除独立本地读改写/发布函数：`read_local_provider_value`、`write_local_provider_value`、`read_provider_config`、`write_provider_config`、`delete_provider_file`、`publish_provider_config_committed/deleted`；改为整条 `ProviderConfig` 提交记录 + revision/tombstone。 |
| **R08 feat-51** `f558493` | 删除旧的“legacy authority adopt 绕过协作 handoff”入口与其测试 `legacy_authority_adopt_cannot_bypass_cooperative_handoff`；`current_authority_manifest` 收敛为 `try_current_authority_manifest`；统一为 `adopt_authority_at_target` 单一在线接管入口。 |
| **R09 feat-52** `2b9cc13` | 删除“离线旧 Authority 不可强制接管”的拒绝状态与测试 `offline_old_authority_cannot_be_forcefully_taken_over_by_the_target`；旧 `ChatHandoffPhase` 门禁改为离线收敛；新增 `interrupt_detached_turns`、`converge_superseded_handoff`、`DETACHED_TURN_STALE_AFTER`。 |
| **R10 feat-53** `be8b799` | 删除“接管前必须取得全部历史媒体字节”的前置门槛；缺失媒体不再阻止接管，只在依赖读取时失败。 |
| **R11 feat-54** `ed974c3` | 删除“超时/回执未知即失败并重试”的旧放置状态；改为显式 unknown 状态 + 按 Chat 持久化待核对标记（`chatPlacementState.ts`）。 |
| **R12 feat-55** `a876894` | 删除 Chat 自己的重连定时器：`CONVERSATION_LIVE_RECONNECT_DELAY_MS`、`liveActivityRetryTimerRef`、`reconnectCursor`/`reconnectFold`；统一复用 `subscribeConsoleResponse` 的逻辑订阅状态机。 |
| **R13 feat-56** `67a8911` | 删除 `console/src/pages/Chat/owned/conversationConvergence.ts` 及其测试；删除旧 `ConversationStreamEvent` 双窗口聚合；由 `conversationActivityConvergence.ts` + `conversationStateConvergence.ts` 统一本地/远端缺口补齐。 |
| **feat-63** `2cc91b7` | 无生产删除；仅 `console/vitest.setup.ts` +3 测试行（显式注册 jest-dom matchers，适配 vitest 4 / chai 6）。生产 0、测试 +3。 |
| **R14 feat-57** `9a509d8` | 删除跨 Chat 瞬态字段：`stream`、`hasRuntimeState`、`messages`、`model`、`warn`、`oldest`（`turnResidency.ts`）；离开 Chat 丢弃半流式 live turn。 |
| **R15 feat-64** `f0224b1` | 删除客户端伪造审批决定字段：`decidedBy`、`decidedAt`、`rejectionFeedback`、`approvalWaiting` 及本地 `ApprovalStatus` 变更；改为服务端 receipt 视图模型 + 未知时快照读取。 |
| **R16 feat-59** `c1ef7eb` | 删除双窗口搜索状态：`loadHistoryGap`、`locatedReadBusy`、`gap`、`older`、`oldest`、`displayHistory`；改为单一连续定位窗口 + 布尔“有新消息”。 |
| **R17 feat-60** `fd53fc6` | 删除持久化字段/投影：`token_estimate`、`assignedNames`、`turn_agent_name`、`sourceAgent`、`build_prompt_file_snapshots`、prompt 文件副本及重复 Turn metadata；保留 `turn_index` 权威与执行来源事实。 |

## 4. 净减报告

### 4.1 快照对照

| 指标 | 基线 `3fa58dc` | 交付代码树 `d888e24`（后续仅 docs） | 变化 |
|---|---:|---:|---:|
| 生产 SLOC | 458,428 | 458,833 | **+405** |
| 测试 SLOC | 425,472 | 427,279 | +1,807 |
| 总 SLOC | 883,900 | 886,112 | +2,212 |
| 目标源文件数 | 3,350 | 3,343 | −7 |

> 结论：**整批生产 SLOC 未净减少（+405）**。按 BRIEF/EVL 原条件，US47 与“整批生产必须净减少”未达成；本报告如实记录，不通过调整口径凑数。

### 4.2 逐 feat 分项（first-parent parent→merge，SLOC）

| commit | feat | 生产 Δ | 测试 Δ |
|---|---|---:|---:|
| `8c85d40` | feat-45 model-failure-policy | −502 | −540 |
| `f66d3c2` | feat-44 draft-restore | +11 | +269 |
| `fb4158c` | feat-46 submission-acceptance | −16 | +123 |
| `992a438` | feat-47 collaboration-config-copy | −322 | −137 |
| `bf1f633` | feat-48 chat-config-owner | −313 | −286 |
| `929d13c` | feat-49 provider-config-invocation | −100 | +367 |
| `bffe013` | feat-62 provider-sync-ordering-v2 | +240 | +431 |
| `f558493` | feat-51 authority-adoption-online | +511 | −377 |
| `2b9cc13` | feat-52 authority-adoption-offline | +293 | +286 |
| `be8b799` | feat-53 media-on-demand | +34 | +169 |
| `ed974c3` | feat-54 authority-unknown-result | +418 | +426 |
| `a876894` | feat-55 subscription-recovery | +62 | +117 |
| `67a8911` | feat-56 live-gap-recovery | +203 | +260 |
| `2cc91b7` | feat-63 console-test-matchers | 0 | +3 |
| `9a509d8` | feat-57 chat-transient-cache | −11 | +88 |
| `f0224b1` | feat-64 approval-receipts-v2 | −12 | +323 |
| `c1ef7eb` | feat-59 search-history-window | −25 | +113 |
| `fd53fc6` | feat-60 chat-storage-fields | −116 | +77 |
| `00b3d8f` | feat-65 batch-acceptance-fixes（验收修复） | **+50** | **+96** |
| **19 个 merge 合计** | | **+405** | **+1,808** |
| 交付 HEAD `d888e24` | `00b3d8f` + D4-1 fmt-only | 0 | −1 |
| **最终合计** | | **+405** | **+1,807** |

> 校验：`Σ merge 生产 +405 = 458,833 − 458,428`；`Σ merge 测试 +1,808 = 427,280 − 425,472`；交付 HEAD 测试 `427,279 = 427,280 − 1`（D4-1 合并两行）。**19 项分项之和与快照差一致。**

### 4.3 结构分类（必须分开看）

**A. 删除收益（8 个结构删除票）**：feat-45 −502、feat-47 −322、feat-48 −313、feat-49 −100、feat-57 −11、feat-59 −25、feat-60 −116、feat-64 −12 = **−1,401**。
另 feat-46（受理语义整改）生产 −16。全部负向合计 **−1,417**（feat-65 的 fmt-only 变更不影响生产 SLOC，故该合计不变）。

**B. 正确性/能力切片的新增**：feat-44 +11、feat-51 +511、feat-52 +293、feat-53 +34、feat-54 +418、feat-55 +62、feat-56 +203、feat-62 +240、**feat-65 +50** = **+1,822**；feat-63 生产 0。

其中：

| 类别 | feat | 生产 Δ | 说明 |
|---|---|---:|---|
| 预算内正常 | feat-44 | +11 | R01 预算 ≤80 |
| 预算内正常 | feat-53 | +34 | R10 预算 ≤200 |
| 预算内正常 | feat-62 | +240 | R07 预算 ≤300 |
| 用户批准例外 | feat-52 | +293 | 超出 R09 预算 200 共 +93；已批准为例外 |
| 用户批准例外 | feat-56 | +203 | 原要求净减，已批准为例外 |
| **PM 授权的验收修复** | feat-65 | **+50** | local-conflict-first precheck + e2e fixture；计入正确性成本，不是删除收益 |
| **未列入已批准例外/预算** | feat-51 / feat-54 / feat-55 | **+511 / +418 / +62（合计 +991）** | 需 PM/用户确认其“局部净增说明与预算” |

> 一句话结论：本批 = **删除收益 1,401 + feat-46 受理整改 16 + 正确性/能力新增 1,822 → 净 +405**。这是“删减 + 为 Authority/Provider 正确性投入”的结构，不是单纯的缩减失败，但**不是 BRIEF 要求的整批生产净减少**。PM 要求按诚实口径呈现，最终由用户裁决。

### 4.4 测试 SLOC +1,807 的构成（不是把生产搬进测试）

按 `git diff --name-status 3fa58dc..d888e24` 分类，逐个文件统计测试 SLOC：

| 类型 | 文件数 | 基线测试 SLOC | HEAD 测试 SLOC | 变化 |
|---|---:|---:|---:|---:|
| 新增测试路径文件（A） | 5 | 0 | 1,411 | +1,411 |
| 修改测试路径文件（M） | 74 | 92,503 | 94,226 | +1,723 |
| 删除测试路径文件（D） | 6 | 1,342 | 0 | −1,342 |
| Rust `src/` 内联 `#[cfg(test)]`（仅 `crates/rua-agent/src/runtime/mod.rs`） | 1 | 19 | 34 | +15 |
| **合计** | | | | **+1,807** |

- 5 个新增测试文件：`retry_behavior_tests.rs`（+525）、`contract_providers/config_call_data.rs`（+343）、`conversationActivityConvergence.test.ts`（+330）、`consoleSubscription.test.ts`（+117）、`unit_server/adopt_receipt_epoch.rs`（+96）。
- 最大改写：`useConversationViewRuntime.test.ts` +472、`provider_adapter.rs` +418、`OwnedChatPage.test.tsx` +293。
- feat-65 的 e2e fixture/断言改动计入 M 类（合计 +96 测试行），不是生产代码搬移。
- 生产代碼进入测试目录的唯一可见项是 `rua-agent/src/runtime/mod.rs` 的内联测试 +15；其余生产文件没有“生产减少、测试等额增加”的搬移迹象。
- 删除测试主要是旧机制测试：`retry_selfheal_tests.rs` −552、`fallback_chat_model.rs` −338、`conversationConvergence.test.ts` −330、`configurationDiff.test.ts` −61。均对应 §3 的退出机制，不是删有效行为测试。

### 4.5 净减数字更正记录（保留痕迹）

- **早期版本（feat-65 合并前）**曾以 `fd53fc6` 为“最终 HEAD”，得到生产 `458,783`、测试 `427,184`、**+355**。该数字已被本版取代。
- 交付代码树为 `d888e24`（= `00b3d8f` + docs/fmt-only 提交；其后提交仅改本报告）。EVL 指出早期快照漏掉 feat-65 的合并与 +50 生产增量；更正后：
  - 生产 `458,833`（+405）
  - 测试 `427,279`（+1,807；merge tip `00b3d8f` 为 `427,280`，D4-1 再 −1）
  - 合并数 19（含 feat-65）
- 原因：早期快照取在修复票合并之前，且逐 feat 分项只覆盖 18 次合并。**净减快照必须取最终交付 HEAD；中途合并修复票必须计入逐 feat 分项。**

### 4.5 feat-63 核实

```bash
git show --stat 2cc91b7
# console/vitest.setup.ts | 3 +++
```

`feat-63` 只改 `console/vitest.setup.ts`（显式注册 jest-dom matchers，适配 vitest 4 / chai 6）；生产 0、测试 +3。确认它不承担任何 R 编号，也不影响净减结论。

## 5. 测试与门禁执行

### 5.1 console 组合测试（vitest）

```bash
cd console
./node_modules/.bin/vitest run <18 个本批触及的 spec>
# Test Files 18 passed (18)
# Tests      684 passed (684)
```

feat-65 合并后（HEAD `00b3d8f`）同一命令重跑：**18 files / 684 tests passed**，结果不变。

覆盖：草稿导航、Composer、ConversationSurface、useConversationViewRuntime、conversation API、配置保存按钮、任务活动、放置状态、consoleSubscription、活动/状态收敛、stream、locatedHistory、审批消息列表、projection。

**抖动记录**：同一命令在冷缓存首跑出现 1 个失败：
`useConversationViewRuntime.test.ts > does not duplicate a local submit after canonical live user message converges with history`（`waitFor` 默认 1s 超时，期望 `["msg-user-1","msg-assistant-1"]`，收到 `[]`）。
- 单测在暖缓存下连跑 3/3 通过；整套 684/684 通过。
- 该测试在基线单独运行通过；从 feat-55 起的每个临时树冷跑均失败，说明 **feat-55 的订阅路径增加了冷启动延迟**，放大了该测试的 1s 超时。列为已知抖动（D5），不判为产品功能失败，但建议后续把该断言改为显式等待/提高超时。

### 5.2 桌面组合 E2E（Playwright，系统 Chrome）

```bash
cd console
./node_modules/.bin/playwright test --config playwright.f61-temp.config.ts
```

运行的 spec：`agent-draft-lifecycle.spec.ts`、`owned-turn-residency.spec.ts`、`device-sync-responsive.spec.ts`（均使用 `page.route` mock API；`playwright.f61-temp.config.ts` 仅为本次验收的临时配置，已删除、未入库）。

**修复前（HEAD `fd53fc6`，feat-65 之前）**

```text
10 passed, 7 failed
- agent-draft-lifecycle ×4 全部失败（首个失败点 line 208 `.rua-chat-message--user`）
- owned-turn-residency ×2（基线既有）
- device-sync-responsive ×1（基线既有）
```

**修复后（HEAD `00b3d8f`，feat-65 之后）**

```text
agent-draft-lifecycle（单独跑）：4 passed
三 spec 合并跑：13 passed, 4 failed
```

| 结果 | 用例 | 判定 |
|---|---|---|
| **PASS ×4** | `agent-draft-lifecycle.spec.ts`（submit / submit-fails / upload / acp） | **D1 已修复**：feat-65 让 fixture 在受理后经 live 推送 canonical `user_message`，并新增“受理前不得出现 user 消息”的负向断言。基线通过 → feat-46 起 4/4 失败 → feat-65 后 4/4 通过。 |
| FAIL ×2 | `owned-turn-residency.spec.ts`「search restores a reclaimed target…」「locates an unloaded turn…」 | **基线既有**：基线同样失败（2/2），与本批无关。 |
| FAIL ×1 | `device-sync-responsive.spec.ts`「desktop and phone widths keep progress…」 | **基线既有**：基线同样失败。 |
| FAIL ×1（抖动，D6） | `owned-turn-residency.spec.ts`「preserves the reader when an earlier mounted turn grows after layout」 | **既有 order/timing 抖动**：基线隔离运行 3/3 失败、HEAD 1/3 通过；feat-65 未触及 residency 代码。 |
| PASS ×9 | 其余 turn residency / device sync 用例 | — |

> 说明：本机未安装 Playwright 浏览器二进制；本次使用系统 Chrome（`channel: "chrome"`）执行，未运行 `npx playwright install`。Android 无设备，未执行。

### 5.3 Rust 聚焦测试（本报告实际执行）

```bash
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target cargo test <...> --offline
```

| 命令 | 结果 |
|---|---|
| `-p rua-provider --test capability` | 16 passed |
| `-p rua-provider --test contract_providers` | 44 passed |
| `-p rua-provider --test cells_layout` | 14 passed |
| `-p rua-sync --test sync_foundation provider_adapter` | 24 passed |
| `-p rua-session --test all chat_handoff` | 10 passed |
| `-p rua-chat --test contract_session_authority` | 25 passed / **1 failed（D3，既有）** |
| `-p llm-multiplex --test contract_provider_connections -- --test-threads=1` | 60 passed |
| `-p rua-server --test unit_server adopt_receipt` | 3 passed |
| `-p rua-server --test contract_approval_http -- --test-threads=1` | 13 passed |
| `-p rua-server --test contract_chats_http chats_lifecycle`（修复前） | 55 passed / **4 failed（D2）** |
| `-p rua-server --test contract_chats_http`（修复后，全 theme） | **119 passed / 0 failed** |

**D2 修复前 → 修复后**（`chats_lifecycle`）：

| 用例 | 修复前 预期→实际 | 修复后 | 说明 |
|---|---|---|---|
| `conversation_authority_placement_update_rejects_while_turn_is_active` | 409 → **503** | **PASS（409）** | feat-65 增加 local-conflict-first 预检，活动 Turn 在联系远端前直接拒绝。 |
| `conversation_authority_placement_update_rejects_while_acp_binding_is_active` | 409 → **503** | **PASS（409）** | 同上，活动 ACP binding 直接拒绝。 |
| `manual_authority_switch_rejects_non_terminal_history_boundary` | 409 → **503** | **PASS（409）** | 同上，非终结历史直接拒绝。 |
| `manual_authority_switch_requires_cooperation_from_the_current_authority` | 503 → **200** | **已重命名为 `manual_authority_switch_adopts_the_offline_replica_on_the_selected_target`，断言 200 + placement 更新** | 旧“必须旧端协作”语义退出；新增 `manual_authority_switch_to_unreachable_target_is_unavailable` 覆盖“不可达 → 503 + placement 不变”。 |

```text
修复前：test result: FAILED. 55 passed; 4 failed
修复后：test result: ok. 119 passed; 0 failed
```

feat-65 的 `handoff.rs` 新增 `ensure_local_authority_steady`，在 `try_current_authority_manifest` / `deliver_authority_adoption` 之前检查活动 Turn、ACP binding 与非终结历史；PM 裁决的 409/503/200 顺序已被测试覆盖。

### 5.4 最终门禁（release-gate）

```bash
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target \
  bash scripts/tests/release-gate.sh --ref 3fa58dc --report /tmp/f61-release-gate.md
# 修复前（HEAD fd53fc6）：Total: 10  Passed: 6  Failed: 4

# 修复后（HEAD 00b3d8f，feat-65 合并）
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target \
  bash scripts/tests/release-gate.sh --ref 3fa58dc --report /tmp/f61-release-gate-after.md
# Total: 10  Passed: 6  Failed: 4（失败项相同；fmt 失败文件 32 → 16，本批新增清零）
```

| Gate | 结果 | 说明 |
|---|---|---|
| touched-clippy-and-tests | FAIL | `cargo` 在 `--offline` 下缺 `addr2line v0.25.1`；属离线 registry 缺包，非代码错误。见 §5.5 的补充运行。 |
| cargo fmt | **FAIL** | 本批新增已清零（含 D4-1 授权 fmt-only 变更）；仍有 **16 个基线既有**文件失败（§5.7）。 |
| desktop fmt | PASS | — |
| feature-flags | PASS | — |
| config-roundtrip | PASS | — |
| threat-model | PASS | — |
| desktop-signing-contract | PASS | — |
| desktop-release-contract | FAIL | `test_preview_collection_excludes_deb_internal_archives`：`npm error could not determine executable to run`；本机 npm 环境/脚本既有问题。 |
| desktop-automation-staging | PASS | — |
| android-release-contract | FAIL | 4 个测试；含 `cargo metadata` 在临时目录找不到 `Cargo.toml`、嵌套 release-gate 结果比较失败；属脚本/环境既有问题，且未构建 APK。 |

### 5.5 Clippy 补充运行（无法完成，阻塞）

`clippy-touched.sh main --test` 在本票 worktree 与 `main` 的 diff 只有文档（本票不改产品代码），按脚本会直接输出 “no changed files vs main — nothing to clippy”；因此本报告改用批次范围 `--ref 3fa58dc` 运行。

- 直接运行：`cargo clippy -p <10 个触及 crate> --all-targets --offline -- -D warnings` → **失败于下载 `addr2line v0.25.1`**。
- 在线重跑（去掉 `--offline`）→ 先失败于 `vendor/iroh/build.rs` 的 `semicolon_in_expressions_from_non_local_macros`（`-D warnings` 提升为 error，vendored 文件本批未改动）。
- 追加 `-A` 后继续 → 又失败于 `libs/json-repair/src/error.rs` 的 `clippy::redundant_field_names`，再失败于 `libs/sqlite-vecstore` 的 `clippy::chunks_exact_*`（均为未触及的 workspace 成员，Rust 1.100 新 lint）。

结论：**本机 Clippy 门禁无法给出本批 crate 的有效结论**；阻塞原因记录为“离线 registry 缺包 + Rust 1.100 对未改动 workspace 成员的新 lint”，不伪造通过。PM 提到的 `rua-server` 3 处既有 lint（`candidate_completion.rs`、`conversation_authority.rs`、`product_tool_before.rs`）未被本次运行触及（构建先停在依赖成员）。

### 5.6 Android

- 无 Android 设备/模拟器；未执行 `adb`、APK 安装或 Android E2E。
- 未构建 debug APK；`android-release-contract` 的失败是脚本/环境问题，不能当作 Android 产品验收。
- 因此 US45 的 Android 部分记为 **未执行**，不是通过。

### 5.7 fmt 漂移：修复前 → 修复后（集合对比法）

方法：分别对基线 `3fa58dc` 与当前 HEAD `00b3d8f` 运行
`cargo fmt --all -- --check`，抽取 `Diff in <path>` 中失败文件集合，再用 `comm` 比较。

```bash
# 基线（3fa58dc 的 git archive 树）
cargo fmt --all -- --check 2>&1 | grep '^Diff in' | sed -E 's#^Diff in .*/##; s/:[0-9]+:$//' | sort -u > /tmp/fmt-base-files.txt
# 当前 HEAD（00b3d8f）
cargo fmt --all -- --check 2>&1 | grep '^Diff in' | sed -E 's#^Diff in .*feat-61-combined-acceptance/##; s/:[0-9]+:$//' | sort -u > /tmp/fmt-after-files.txt

wc -l /tmp/fmt-base-files.txt /tmp/fmt-after-files.txt
# 16 /tmp/fmt-base-files.txt
# 17 /tmp/fmt-after-files.txt

comm -23 /tmp/fmt-after-files.txt /tmp/fmt-base-files.txt
# crates/rua-server/tests/contract_chats_http/chats_lifecycle.rs

comm -13 /tmp/fmt-after-files.txt /tmp/fmt-base-files.txt
# (empty)
```

**BRIEF 列的 16 个本批文件：已全部清零（不再出现在失败集合中）**：

```text
crates/rua-agent/tests/runtime/incremental_turn_persistence.rs
crates/rua-provider/src/cells.rs
crates/rua-provider/src/config_loader.rs
crates/rua-provider/src/lib.rs
crates/rua-provider/src/manager.rs
crates/rua-provider/src/secret_field_io.rs
crates/rua-provider/tests/contract_providers/config_call_data.rs
crates/rua-provider/tests/contract_providers/configured_requests.rs
crates/rua-provider/tests/contract_providers/manager_persistence.rs
crates/rua-server/src/endpoints/models.rs
crates/rua-server/src/local_model_resume.rs
crates/rua-server/src/services/conversation_input_intake/handoff.rs
crates/rua-server/tests/infra/device_session_control_view/handoff_lost_receipt.rs
crates/rua-server/tests/infra/remote_conversation_input.rs
crates/rua-sync/src/provider_adapter.rs
libs/llm-multiplex/src/transport.rs
```

**D4-1 授权 fmt-only 变更后（最终状态）**

```bash
rustfmt --edition 2021 crates/rua-server/tests/contract_chats_http/chats_lifecycle.rs
cargo fmt --all -- --check 2>&1 | grep '^Diff in' | sed -E 's#^Diff in .*feat-61-combined-acceptance/##; s/:[0-9]+:$//' | sort -u > /tmp/fmt-final-files.txt
wc -l /tmp/fmt-final-files.txt
# 16
comm -23 /tmp/fmt-final-files.txt /tmp/fmt-base-files.txt
# (empty)  ← 本批新增 = 0
comm -13 /tmp/fmt-final-files.txt /tmp/fmt-base-files.txt
# (empty)  ← 基线既有文件一个未被改动
```

最终仍失败的 **16 个文件全部是基线既有**：

```text
crates/rua-agent/src/memory_manager/reindex.rs
crates/rua-agent/tests/memory/memory_delete_tool.rs
crates/rua-agent/tests/memory/memory_get_tool.rs
crates/rua-agent/tests/registry_via_cells/agent_cells.rs
crates/rua-agent/tests/unit_memory/llm_memory_manager.rs
crates/rua-plugin-runtime/tests/all/lifecycle.rs
crates/rua-server/src/services/conversation_input_intake.rs
crates/rua-server/src/services/device_command_bus.rs
crates/rua-server/tests/contract_acp_http/acp_routes.rs
crates/rua-server/tests/contract_memory_http/memory_routes.rs
crates/rua-server/tests/contract_skills_http/workspace_skills.rs
crates/rua-server/tests/infra/conversation_authority.rs
crates/rua-server/tests/infra/device_session_control_view.rs
crates/rua-sync/tests/sync_foundation/provider_adapter.rs
crates/rua-sync/tests/sync_foundation/shared_mcp_adapter.rs
crates/rua-task/src/runtime.rs
```

> 结论：**BRIEF 的 16 个本批文件已清零；feat-65 新增的 1 个漂移也由 D4-1 授权变更清零。`cargo fmt --all -- --check` 仍 FAIL 仅因 16 个基线既有文件，不计为本批未完成。**

**方法学说明（下一批避免重复踩坑）**：`git diff -w` 是逐行忽略空白；当 rustfmt 把两行合并为一行时，行边界变化会让 `git diff -w` 仍非空。判断折行是否纯格式，应用“剔除全部空白后的内容哈希一致”，而不是 `git diff -w` 为空。

## 6. 未完成 / 未执行项与已知限制

### 6.1 本票发现的缺陷与修复记录（feat-65 后）

| ID | 问题 | 证据 | 归属切片 | 状态 |
|---|---|---|---|---|
| **D1** | `console/e2e/agent-draft-lifecycle.spec.ts` 4 个场景失败 | 基线 `3fa58dc` 4/4 通过；从 `fb4158c`（feat-46）起 4/4 失败（逐 merge bisect） | R03 feat-46 | **已修复（feat-65）**：4 failed → 4 passed |
| **D2** | `contract_chats_http/chats_lifecycle` 4 个测试失败 | 55 passed / 4 failed | R08 feat-51（契约变更） | **已修复（feat-65）**：全 theme 119 passed / 0 failed |
| **D3** | `legacy_project_fixed_policy_is_upgraded_once_and_keeps_independent_fields` 失败 | 25 passed / 1 failed；该测试与升级行为在 `73d0013`（本批之前）已不一致 | 既有技术债 | 待清理（非本批引入，不在 feat-65 范围） |
| **D4** | `cargo fmt --all -- --check` 失败 | 修复前 32 files（16 本批 + 16 基线）；最终 16 files（全部基线，本批新增 0） | feat-49/62/52 + feat-65 自身 | **已修复**：BRIEF 16 个 + D4-1 授权变更均已清零 |
| **D5** | vitest 冷启动 1 例超时抖动 | 冷缓存首跑失败；暖缓存 3/3、整套 684/684 通过 | feat-55 订阅路径放大 1s 超时 | 待测试加固（非产品失败） |
| **D6** | `owned-turn-residency.spec.ts`「preserves the reader…」抖动 | 基线隔离 3/3 失败；HEAD 1/3 通过；feat-65 未触及 residency 代码 | 既有 order/timing 抖动 | 既有，非本批引入 |

#### D1：Playwright `agent-draft-lifecycle` 4 个失败用例

**修复与复测（feat-65）**

- 实现：`9867d7dd66db97744592fa4b522fb24b24cc99a9`；合并：`00b3d8fb0b1a415d18759793b2f83182478299a9`。
- `console/e2e/fixtures/consoleTransport.ts` 改为**受理后经 live 推送 canonical `user_message`**；spec 新增“受理前不得出现 user 消息”的负向断言（禁止恢复乐观消息）。
- 修复前：`playwright test --config playwright.f61-temp.config.ts`（3 spec）→ `10 passed, 7 failed`，其中 D1 4 例失败，首个失败点 line 208。
- 修复后（draft 单独）：同一 spec → **4 passed (11.7s)**：

```text
✓ restores the draft execution device before submit (2.9s)
✓ restores the draft execution device before submit-fails (2.6s)
✓ restores the draft execution device before upload (2.5s)
✓ restores the draft execution device before acp (2.7s)
4 passed (11.7s)
```

- 修复后（三 spec 合并）：`13 passed, 4 failed`；4 个失败均为既有项（2 个 turn-residency、1 个 device-sync、1 个 D6 抖动），D1 不再出现。

用例名（`operation` 参数）：
1. `restores the draft execution device before submit`
2. `restores the draft execution device before submit-fails`
3. `restores the draft execution device before upload`
4. `restores the draft execution device before acp`

当前测试在提交后的断言链：
- 只发出 1 次提交请求，且 `chat_id` / `agent_id: "default"` / `target_device_id: "desktop"` / `model` 匹配；ACP 场景还断言 `initial_acp.runner="test"`，上传场景断言 `requests[0].input` 含 `media/<id>`；
- `.rua-chat-message--user` 含文本 `first input`（**首个失败点，line 208**）；
- 输入框被清空（`toHaveValue("")`）；
- `.rua-chat-remote-pending` 含 `/Delivering|Sending/`；
- 释放提交 gate 后：`submit-fails` 场景恢复输入并可刷新保留；其他场景要求 `.rua-chat-remote-pending` 变为 `Delivered, waiting for result` 且 `.rua-chat-message--user` 计数为 1；
- 写请求集合恰为（可选 media）+ `/chats/{id}/console/submit`。

失败原因不是单一断言：fixture 的 `GET /chats/{id}` 恒返回 `messages: []`，也没有 live SSE 把受理后的 canonical user message 送回视图。feat-46 已删除“提交即插入乐观消息”，因此首处 `.rua-chat-message--user` 断言必然失败；即使只改这一处，后续“计数=1 / Delivered waiting”断言仍缺少 canonical 消息来源。**修复方式应是让 fixture 在受理后返回该消息（history 或 live），而不是恢复乐观消息。**

#### D2：`contract_chats_http/chats_lifecycle` 4 个失败用例

**修复与复测（feat-65）**

PM 裁决：**本地非稳态冲突优先于远端 → 409；目标不可达/超时 → 503；target-owned adoption 成功 → 200**。

- 实现：`9867d7d` 在 `crates/rua-server/src/services/conversation_input_intake/handoff.rs` 新增 `ensure_local_authority_steady`，在 `try_current_authority_manifest` / `deliver_authority_adoption` 之前检查活动 Turn、ACP binding 与非终结历史。
- `manual_authority_switch_requires_cooperation_from_the_current_authority` 重命名为 **`manual_authority_switch_adopts_the_offline_replica_on_the_selected_target`**（断言 200 + placement 更新）。
- 新增 **`manual_authority_switch_to_unreachable_target_is_unavailable`**（断言 503 + placement 不变）。
- 修复前：`cargo test -p rua-server --test contract_chats_http chats_lifecycle` → `55 passed; 4 failed`。
- 修复后：`CARGO_BUILD_JOBS=2 cargo test -p rua-server --test contract_chats_http`（全 theme）→ **`119 passed; 0 failed; finished in 113.70s`**。

```text
修复前：test result: FAILED. 55 passed; 4 failed
修复后：test result: ok. 119 passed; 0 failed
```

PM 已给定判定原则：**409 = 真实状态冲突（活动 Turn / 排队输入 / 未决审批 / 活动 ACP 绑定）；503 = 目标 Authority 不可达/不可用；200 = target-owned adoption 成功。**

| 完整用例名 | 场景 | 预期 | 实际 | 判定 |
|---|---|---|---|---|
| `chats_lifecycle::conversation_authority_placement_update_rejects_while_turn_is_active` | Chat 有活动 Turn；`PUT /api/chats/{id}/authority-placement` 到 `device-b` | 409，detail `cannot change authority placement while the chat has an active turn` | **503** | 状态冲突应 409；当前 fixture 的当前 Authority 未被模拟，代码先联系远端并返回 “Current Authority history is unavailable”。需把 fixture 改为可达 Authority 后验证 409；若要求本地冲突优先，则属产品顺序调整。 |
| `chats_lifecycle::conversation_authority_placement_update_rejects_while_acp_binding_is_active` | Chat 有活动 ACP passthrough binding；PUT 到 `device-b` | 409，detail `Current chat is in ACP mode. Exit ACP before changing the authority device.` | **503** | 同上：ACP 属真实状态冲突，应为 409；fixture 未模拟当前 Authority。 |
| `chats_lifecycle::manual_authority_switch_rejects_non_terminal_history_boundary` | 当前 Authority 为本地；历史有进行中 evergreen turn；PUT 到 `next-authority-device` | 409，detail `latest conversation turn is not terminal` | **503** | 目标设备 `next-authority-device` 不可达，新实现把非终态检查放在 target-owned `adopt_authority_at_target` 内，未在投递前做本地检查。按原则 503 是“目标不可达”，但丢失了 409 状态冲突覆盖；需补一个可达 target 的用例，或决定本地预检。 |
| `chats_lifecycle::manual_authority_switch_requires_cooperation_from_the_current_authority` | 当前 Authority 为 `previous-authority-device`（未模拟）；PUT 到本地设备 | 旧语义：503 且 placement 保持旧值 | **200**，placement 被 target-owned adoption 更新 | **旧断言基于旧语义**。新契约就是目标端自行提交接管、无需旧端协作；应改为断言 200 + 新 placement（并保留“旧端不可达”分支的 503 用例）。 |

结论：4 例中 1 例（cooperation）确定是旧语义；3 例（409 vs 503）不是简单的断言过期，而是 **fixture 未模拟可达 Authority** 导致状态冲突路径未被覆盖。修复时应补可达 Authority / 可达 target 的 fixture 并保留 409 断言；若 PM 要求“本地状态冲突优先于远端联系”，那是产品顺序变更，需另开 fix feat。


#### D4：fmt 修复记录（已修复）

- 修复前：`cargo fmt --all -- --check` → 32 个失败文件（16 个本批新增 + 16 个基线既有）。
- feat-65：BRIEF 列的 16 个文件格式化干净；但 feat-65 编辑的 `chats_lifecycle.rs` 新增 1 处 rustfmt 漂移（17 files）。
- **D4-1**：feat-65 新增的 `chats_lifecycle.rs` 存在 1 处 rustfmt 漂移（第 2072 行恰好 100 列，rustfmt 要求合并两行）。由 feat-61 在 **PM 授权**下以 fmt-only 变更清除，仅执行 `rustfmt --edition 2021 <file>`，未手工编辑。
  - **纯格式证明**：剔除全部空白后的 SHA-256 前后一致（`cefa278466040b790d4003b9596d1006cc97ba7ddb2da6e1c97aebf8ca9b3829`）；字节数 197,167 → 197,159（−8 = 1 换行 + 7 缩进空格）。
  - 实际 hunk：

```diff
@@ -2069,8 +2069,7 @@ async fn manual_authority_switch_to_unreachable_target_is_unavailable() {
-    let created =
-        seed_materialized_chat(&app, agent_id, "Authority unreachable target chat").await;
+    let created = seed_materialized_chat(&app, agent_id, "Authority unreachable target chat").await;
```

- 最终：`wc -l /tmp/fmt-final-files.txt` = **16**；`comm -23`（本批新增）= **空**；`comm -13`（基线被改）= **空**。
- 结论：**本批新增 fmt 漂移 = 0**；`cargo fmt --all -- --check` 仍 FAIL 仅因 16 个基线既有文件。

**本票负向验收口径（与 PM/EVL 同步）**：本票除 D4-1 的 fmt-only 授权变更外，不改任何 `crates/`/`console/`/`libs/` 产品代码；D4-1 的纯格式性由“剔除全部空白后的 SHA-256 一致”证明（并非 `git diff -w` 为空——折行会改变行边界，该判据不适用）。


| 项 | 状态 | 原因 / 说明 |
|---|---|---|
| Android 设备验收（US45） | **未执行** | 本机无 Android 设备/模拟器，未构建/安装 APK。 |
| 全量 `rua-server` 主题测试（`infra`、`contract_product_hooks_http` 等） | **未执行** | 本票按 BRIEF 只做组合验收与聚焦测试；`release-gate` 的 `-p rua-server` 全量测试在下载阶段已阻塞。 |
| `cargo-nextest` | 未安装 | 脚本回退 `cargo test`，且 `--offline` 缺 `addr2line`；未擅自安装工具链。 |
| Playwright 浏览器二进制 | 未安装 | 使用系统 Chrome；未运行 `npx playwright install`。 |
| 真实服务端桌面 E2E（multimodal/media 需 `RUA_LIVE_CHAT_MEDIA_*` 的 spec） | 未执行 | 需要隔离 Rua 服务与 loopback 模型；本次只跑 mock API 的桌面 spec。 |
| 搜索定位态：无未读数字 | 已知限制 | 退化为“有新消息 · 返回最新”布尔提示；定位时若最新首页尚未加载则不显示提示。 |
| 审批未知态 | 已知限制 | 额外一次快照读取（非轮询）。 |
| 直播缺口身份不一致 | 已知限制 | 丢弃并 `console.warn`，不重试。 |
| `contract_approval_http` 并行 fixture | 已知限制 | 并行模式有既有 `no such table: chat_index` 竞态；本次用 `--test-threads=1`。 |
| vitest 冷启动抖动（D5） | 已知限制 | 见 §5.1；暖缓存稳定。 |

## 7. CONTEXT 与 ADR 实现符合性记录

本批已按“只写实际实现”更新：

- `CONTEXT.md`：新增“2026-12-04 批次实现核对（2026-12-05）”小节，标注草稿、单一配置、`config_revision`、Provider 调用数据、Authority 接管、媒体按需、订阅恢复、瞬态缓存、审批回执、搜索窗口、存储字段的已实现行为与未验证边界。
- `docs/adr/0022-...authority...`：记录 target-owned adoption、离线收敛、Epoch 接收校验已实现；保留“未知回执/远端不可达优先返回 503”为待确认风险。
- `docs/adr/0028-...chat-running-config...`：记录直接保存、完整快照、`config_revision`、Turn 领取时捕获已实现；删除预览/指纹协议。
- `docs/adr/0030-...media...`：记录接管不再等待历史媒体字节、按需读取失败已实现；prepare→commit 竞态（D5 旧缺口）仍未被本批覆盖。
- `docs/adr/0039-...sync...`：记录 Provider 整条记录 revision/tombstone 同步已实现。
- `docs/adr/0053-...collaboration...`：记录创建时复制、后续独立、旧传播协议退出。
- `docs/adr/0059-...unified-chat...`：记录本轮只完成 Chat/Provider/接管/订阅/UI 切片，未宣称 D1–D48 全量完成。
- `docs/adr/0060-...lifecycle...`：把 2026-12-04 的“handlers reject adoption”更新为“已由 feat-51/52 实现 target-owned adoption”，同时保留 draft e2e 失败为待补。

## 8. 复现命令汇总

```bash
# feat-65 合并（本票实际执行：fast-forward）
git merge main
git rev-parse HEAD   # 00b3d8fb0b1a415d18759793b2f83182478299a9
git diff --name-only main -- crates console libs | wc -l   # 0

# 修复后复测
cd console && ./node_modules/.bin/playwright test --config playwright.f61-temp.config.ts   # draft: 4 passed
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target CARGO_BUILD_JOBS=2 \
  cargo test -p rua-server --test contract_chats_http --offline   # 119 passed
cargo fmt --all -- --check    # 17 files = 16 baseline + 1 feat-65 new
```

```bash
# 基线 / 最终 SLOC
python3 .scratch/code-simplification-2026-12-02/measurements/count_loc.py --repo <worktree> --rev 3fa58dc
python3 .scratch/code-simplification-2026-12-02/measurements/count_loc.py --repo <worktree> --rev HEAD

# console 组合
cd console && ./node_modules/.bin/vitest run <18 个 spec>

# 桌面 mock E2E（本次临时配置）
cd console && ./node_modules/.bin/playwright test --config playwright.f61-temp.config.ts

# Rust 聚焦
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target cargo test -p rua-provider --test capability --offline
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target cargo test -p rua-provider --test contract_providers --offline
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target cargo test -p rua-sync --test sync_foundation provider_adapter --offline
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target cargo test -p rua-session --test all chat_handoff --offline
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target cargo test -p rua-server --test contract_approval_http --offline -- --test-threads=1

# 门禁
CARGO_TARGET_DIR=/Users/admin/MyProjects/rua/target bash scripts/tests/release-gate.sh --ref 3fa58dc --report /tmp/f61-release-gate.md
```

## 9. 待补 / 退回切片

1. **D1（已由 feat-65 修复）**：`agent-draft-lifecycle` fixture 改为受理后经 live 推送 canonical `user_message`；4/4 通过。
2. **D2（已由 feat-65 修复）**：`contract_chats_http` 全 theme 119/0；本地非稳态预检先于远端 dispatch；#4 改名并新增 503 用例。
3. **D4（已修复）**：BRIEF 16 个文件 + D4-1 的 `chats_lifecycle.rs` 授权 fmt-only 变更均已清零；最终仅剩 16 个基线既有文件。
4. **D3 既有技术债**：`73d0013` 移除旧 Project 固定策略升级后，`legacy_project_fixed_policy_is_upgraded_once_and_keeps_independent_fields` 测试未删除；按“只维护当前格式”应删除或改为拒绝旧格式。
5. **D6 既有 e2e 抖动**：`owned-turn-residency.spec.ts`「preserves the reader when an earlier mounted turn grows after layout」在基线与 HEAD 均不稳定；建议单独加固。
6. **净减**：若用户要求维持“整批生产净减少”，需另开 fix feat 对 feat-51/54/55 等 +991 的未预算新增做真实收敛；本票不通过删测试或搬代码制造净减。
