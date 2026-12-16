# VoiceX：连击录音热键，把语音直发 Orca Bot

> 按 team-plan（L2，两个阶段）。状态：已定稿；2026-12-16 按预审意见修订第 1 版（见文末修订记录）。
> 本文是**可入库的公开版**：不含本机路径、对话/项目 ID、Bot 名字或个人配置。私有部署参数（仓库位置、安装位置、备份与换装步骤）只在仓库外的项目档案里，由调度师按档案执行。
> 基线：upstream `xuyungit/VoiceX` `main @ 4725227`（v0.23.1）。Rust 路径相对 `src-tauri/src/`。

## 1. 外部可见变化

### 设置（输入 → 热键 区块）
| 项 | 内容 |
| --- | --- |
| 录音热键 | 不变 |
| 翻译触发方式 | 双击 / 三击 / 关闭（新增「三击」） |
| AI 派发触发方式（新增） | 双击 / 三击 / 关闭 |
| 发给（新增） | 下拉选一个 Orca Bot；AI 派发为「关闭」时置灰 |
| 连击时间窗口 | 原「双击时间窗口」改名，双击三击共用；两种触发都关闭时置灰 |

- 首次运行没有 fork 配置文件时：翻译触发从现有官方字段 `translationTriggerMode` 的合法值初始化（`off`→关闭，`double_tap`→双击；全新安装即官方默认双击），AI 派发 = 关闭，目标为空，并落盘。AI 派发只有在「触发方式不是关闭」**且**已选目标时才占用连击档位；未选目标时该档视为无绑定（按普通听写处理），不出现派发失败提示（避免没有 Orca 的用户丢掉原有手势）。
- 两者不能选同一个：另一项已占用的选项在下拉里置灰，后缀「（已用于翻译）」/「（已用于 AI 派发）」。互斥按两项的配置值判断，与 LLM 页的翻译总开关无关（翻译总开关关掉时翻译下拉照原逻辑置灰，但它占的档位保留；手势判定时翻译档位视为无目标）。
- 写死「双击」次数的现有说明一律改成不写次数的说法：输入页 `input.translationTriggerNote`、`input.doubleTapWindowNote`，以及 LLM 设置页 `src/views/LlmSettings.vue` 引用的 `zh-CN.ts` / `en-US.ts` 第 646 行附近的「双击触发」说明（可直接删除，不加新解释）。
- 右上角手势标签按当前设置动态显示，如「单击 免按说话 · 长按 按住说话 · 双击 AI 派发 · 三击 翻译」。

### 使用（以 AI 派发 = 双击为例；翻译的连击同样适用新的按住规则）
1. 单击 / 长按：和原来一样（免按说话 / 按住说话，贴字）。
2. 双击，第二下按住不放（≥ 300 ms，固定值）：AI 派发的按住说话，松手即停止录音并直接发出。
3. 双击后松开：AI 派发的免按说话；说完再点一下热键（连击窗口外）即停止并直接发出。
4. 录音中、松手后转写润色处理中、查找目标对话期间，按 `Esc` 都能取消，不发出、不复制。已经交给 Orca 之后 `Esc` 不再撤销发送。
5. 升级成派发时悬浮窗立刻显示 `→ {bot}` 标签（复用 `#intentChip`），实时文字照常显示。
6. 发出后悬浮窗显示「已发给 {bot}」（普通胶囊样式，不是红色报错）并短暂停留后收起，停留期间按热键可立即开始下一次。消息出现在目标 Bot 当前 Home Chat，显示为用户本人发的。派发的文字照常写入 VoiceX 历史（目标应用为空）。
7. 这一回合结束后弹系统通知：标题 Bot 名。能确认是本条消息的回复时，正文是回复第一句；不能确认时正文写「回完了，去 Orca 看」。横幅在屏时点击打开 Orca 里那个对话（Windows 收进通知中心后点击无效）。超过 30 分钟（固定值）或回合失败也弹一条，提示去 Orca 看。
8. 确定没发出去（Orca 没在运行、找不到 Bot（如已删除）、Orca 拒收）：悬浮窗显示原因；复制剪贴板成功才说「文字已复制」，失败就不说。
9. 不确定发没发出去（交给 Orca 后超时、回执丢失）：悬浮窗写「不确定发出去没有，去 Orca 看一下」（复制成功时加「文字已复制」）；不自动重发。
10. 识别结果为空（含后处理后变空）：不发，按原有空结果处理。

## 2. 范围、复用与本期不做

### 手势状态机（`state.rs`、`session/handlers/hotkey.rs`、`session/message.rs`）
- 现状：第一下按下立即开录（`Idle → Pending`，`hold_threshold_ms` 默认 1000）；阈值前松手进 `HandsFree` 并开双击窗口；窗口内第二下短按把 `intent` 原地升级为 `TranslateEn`；第二下长按目前回落为停止。
- 改法：
  - 按 `tap_count`（1/2/3）+ 滚动 `tap_upgrade_deadline` 升级，目标由配置决定；只有还存在更高一级已启用目标时才为本次松手开下一个窗口，封顶或超时后再按一律判为停止。单击、双击都不额外等待。
  - **模式成对整体覆盖**：每次升级把 `(intent, output_target)` 一起设为三种组合之一——`Assistant + Cursor`（单击/无绑定档）、`Assistant + AiDispatch`、`TranslateEn + Cursor`；不允许只改其中一个。会话重置时两者一起清回 `Assistant + Cursor`。最终模式以最后一次升级所到的档位为准：
    - 双击 = 派发、三击 = 翻译：三击后最终 `TranslateEn + Cursor`，零派发。
    - 双击 = 翻译、三击 = 派发：三击后最终 `Assistant + AiDispatch`，零贴字，只发一次。
  - **目标在升级时固定**：升级到 `AiDispatch` 的那一刻把目标 Bot uuid 与显示名拷进本次会话；悬浮窗标签和发送共用这份，录音中改设置不影响本次。
  - 第 2/3 击按下瞬间升级并刷新悬浮窗，启动按住计时（300 ms，带 generation 防旧计时器串态）。**松手时按实际按下时长结算**：在键盘 Hook 回调里采样单调时间（`Instant`），随按下/松手消息一起传递（`session/message.rs` 的 `HotkeyPressed`/`HotkeyReleased` 增加时间字段），按两者之差判断 ≥ 300 ms 即按「按住说话」结束录音；不用消息处理时刻，也不依赖计时消息是否已到；计时消息只用于提前把悬浮窗切成按住样式。补消息队列积压时 299/300 ms 的用例。
  - 某一档没有绑定（如 AI 派发关闭、翻译 = 三击时的第 2 击）：第 2 击按住 ≥ 300 ms 按普通听写结束并关闭第 3 击窗口；短按松手则继续开第 3 击窗口。
  - **不新增 `ProcessingIntent` 变体**；在 `AppState` 加正交字段 `output_target: Cursor | AiDispatch`。`post_edit::coordinator::next_recording()` 与 `remember_recent_target_app` 在第一击执行，保持不动。
  - 测试：双击→三击与三击→双击两种顺序、空档、窗口边界（恰好在 deadline 前后）、299/300 ms、旧计时器晚到、下一轮会话不继承上一轮模式；改写 `long_second_press_in_upgrade_window_falls_back_to_stop`、`third_tap_after_translation_upgrade_stops_hands_free` 并显式给定手势配置。
- 已知代价（与现状一致）：窗口内再点热键判为升级而不是停止；`Esc` 随时可取消。

### 接入点与唯一提交点
- `session/handlers/asr.rs`：`emit_transcript(&final_text, true)` 之后、`inject_background_guarded` 之前按 `output_target` 分流；派发分支跳过 `post_edit::coordinator::begin_attempt()`、贴字和 `post_edit::prepare/finish_dispatch`，发送前再判一次空。
- **会话协调器串行裁决「取消」与「提交」**，提交点 = 查到目标对话后、启动 `agent send` 子进程之前：
  - 取消先到（含查找目标对话期间）：零发送、零剪贴板，按现有取消流程收尾。
  - 提交先到：之后的 `Esc` 不再当作撤销；只收尾一次——写历史（`target_app = None`）、显示结果提示，不删已交出的内容对应的历史，不丢回执。
  - 交给 Orca 后超时或回执丢失：按「不确定」处理（见第 1 节第 9 条），不报确定未发，不自动重发。
- 测试用假执行器分别阻塞在「查找目标对话」和「agent send 受理」两侧，验证上述三种结果。

### 新模块 `ai_dispatch/`（新逻辑集中在此）
- 配置：独立文件 `ai-dispatch.json`，放在 VoiceX 已解析的数据根目录下（与 `voicex.db` 同一个根，复用 `lib.rs` 里已算好的路径，不另算）。存 `aiDispatchTrigger`、`translationTrigger`（`double_tap` / `triple_tap` / `off`）、目标 Bot uuid 与缓存名字。**仓库里不得写死任何 Bot uuid 或名字**。fork 里读 `translation_trigger_mode` 的两处（`state.rs` 的 `bind_dictation`、`InputSettings.vue`）改为只读这份配置；翻译开关回写官方字段 `translationTriggerMode`（`off` 写 `"off"`，双击或三击都写 `"double_tap"`），**官方字段永不写新值**。不改 `AppSettings` 结构，不升 `CURRENT_SCHEMA_VERSION`。
- 保存：fork 配置与官方字段的写入串行进行（`src/stores/settings.ts` 对整份设置是延迟保存，不能让旧值覆盖新值）；任一写入失败时界面恢复成已保存的值并按现有出错提示方式报「配置更改失败」。
- 派发目标接口，本期仅 Orca 实现：
  - 定位 Orca CLI 可执行文件本体（Windows 上是 `orca.exe`，不经 `orca.cmd` / `cmd /c`；其他平台按同名可执行文件查找），参数数组传递，转写文字作为单个参数，任何情况下不经 shell。进程控制参考 `asr/qwen_local_client.rs`（`tokio::process::Command`、`kill_on_drop`、超时；`CREATE_NO_WINDOW` 用 `cfg(windows)` 隔离），但**不复制它的完整参数日志**——日志里不得出现转写全文。
  1. `orca bot chats --bot <uuid> --json`：`result.bot` 作当前名字；`result.chats` 中 `home && homeOf=="owner" && !closed` 的 `id`。
  2. 提交点后 `orca agent send <id> --text=<全文> --json`（`--text=` 与全文合成单个 argv；该 CLI 不支持用 `--` 结束选项，以 `-` 开头的位置参数会被当成选项）→ 成功回执 `result.status=="accepted"`，取 `result.receipt.requestId`。
  3. 后台循环 `orca agent wait <requestId> --timeout 600 --json`（单次上限 600 秒）：退出码 2（timed_out）且总计未满 1800 秒才继续，其余立即结束。只有 `status=="done"` 且 `outcome=="success"` 才算回答成功。
  4. 绑定本轮回复（保守规则，拿不准就不展示首句）：`orca agent read <id> --limit 20 --json`，同时满足以下全部条件才展示首句——① 本次发送文本在这 20 条里作为 user 消息**恰好出现一次**（出现 0 次，如被截断，或 ≥ 2 次，如同文连发，都不展示）；② 它之后没有任何其他 user 消息；③ 它之后至少有一条 assistant 消息，取**最后一条** assistant 消息作为最终答复（前面的可能是进度）。否则正文用 `notify.replyUnbound`。用例：同文连发（X→A→X→B）、进度后有终答、目标消息被 20 条截断、之后插入他人消息。
  5. 通知点击：`orca bot chats open <id> --bot <uuid> --focus --json`，绑定发送时的那个 Bot 和对话。
  - Orca 调用做成可替换；单测用假程序捕获 argv，覆盖引号、换行、结尾反斜杠、前导 `--`、中文。
- 发送和等待在后台任务，不占 VoiceX 会话；多条等待互不影响；VoiceX 退出时放弃未完成的等待。
- Bot 列表：`orca bot list --json` 的 `result.bots[].id/name`。
- 跨平台：`ai_dispatch` 在所有平台都能编译；找不到 Orca CLI 时设置页「发给」显示 `input.targetOffline`，派发按「Orca 没在运行」失败处理。默认关闭 AI 派发，所以不会接管其他平台用户的翻译手势。

### 其他复用
- 系统通知：`tauri-plugin-notification`（≥ 2.6.0），Rust 端 `on_action` 收 `actionId=="tap"`；文案在 Rust 侧按 `ui_locale::resolve_ui_locale` 选中英文。不做 COM Toast Activator / URI 协议。
- 悬浮窗：`hud_service.rs` 加独立事件，`src/hud/*` 复用 `#intentChip`，窗口尺寸常量不改；「已发给」**不得复用 `finalize.rs` 的 `show_final_notice`**（会染成红色报错）。文案进 `src/i18n/locales/hud.ts`（扁平键，`.replace('{bot}', …)` 插值）。
- 剪贴板：复用现有复制能力并拿到成功/失败结果（`tray.rs` 已有复制失败分支）。
- 设置界面：`src/views/InputSettings.vue` 热键区块；新增项做成独立组件（如 `src/components/settings/AiDispatchSettings.vue`）插入，薄共享状态 `src/stores/aiDispatch.ts`；扩展 `gestureLegend` 与连击窗口置灰条件；翻译触发下拉改读写 fork 配置。

### 本期不做
附带选中文字/剪贴板/截屏；口头点名换 Bot；朗读 Bot 回复；Bot 后续回合和「等你定」提醒推送；语音审批；网页端、其他 CLI；自动拉起 Orca；把按住阈值或超时做成设置。

## 3. 关键取舍与边界

- 不预览直接发：识别错字由目标 Bot 按上下文理解；补救靠录音中的实时文字和提交点前的 `Esc`。
- 兼容：单击、长按、原有朗读热键行为不变；第二下长按从「停止」改为「按住说话」，对翻译同样生效。官方字段只写官方合法值；数据库结构不变，换回官方版照常使用。
- 同步上游：上游文件只留钩子；中英文案 key 对齐（`check-i18n`、`hud.ts` 类型）。
- 公开仓库：方案、代码、测试夹具、日志、提交说明与 PR 正文都不得含本机路径、个人 ID、Bot 名字或个人配置；首次推送前逐项核对。

## 4. 阶段与验证

| 阶段 | 交付物 | 实测 |
| --- | --- | --- |
| 1 手势与派发主链路 | 连击状态机、`output_target` 分流与唯一提交点、`ai_dispatch` 模块与 Orca 实现、悬浮窗标签与结果提示、失败/不确定兜底、系统通知与点击 | 免部署/免实测。只用 debug 构建 + 临时数据目录（`VOICEX_DATA_DIR`，仅 debug 生效）+ 手写配置；门禁里用假 Orca、假剪贴板，不真调 Orca |
| 2 设置界面 | 热键区块新增/扩展项、互斥置灰、动态手势标签、连击窗口改名与置灰、「发给」下拉、保存串行与失败恢复、全部说明文案改写 | 候选安装包端到端实测一次 |

- 快测：`pnpm test:unit`、`pnpm check:rust`、`pnpm test:rust`；完整门禁 `pnpm check`。
- 打包：`scripts/Build-VoiceX.ps1 -SkipTrust`（不改 Defender 排除项）。
- 阶段 2 部署（安装包不能靠 `VOICEX_DATA_DIR` 隔离，会用正式数据）：合并前用 worker 分支打**候选安装包**；换装前须得到用户明确同意；先退出正在运行的 VoiceX 并确认没有进程在写数据库，再做一致备份（主库连同未合并的 `-wal`/`-shm` 一起，或用 SQLite 备份接口；备份后校验可打开），备份失败就停止换装；然后覆盖安装候选包。实测通过后合并；合并提交与候选包代码一致时不再重装，否则合并后按同样步骤装正式包。具体安装位置、备份位置见私有项目档案。

### 阶段 2 实测步骤
1. 先确认 LLM 设置页的翻译总开关是开着的。设置 → 输入 → 热键：先把翻译改成「三击」，再把 AI 派发选「双击」，「发给」选你的 Bot；右上角标签随之变化。关掉 VoiceX 再打开，这几项还在。
2. 双击录音热键，第二下按住说「这是派发测试，回复收到」，松手：悬浮窗显示「已发给 {bot}」，没有往光标处贴字；提示还没收起时立刻单击热键，能马上开始新一次听写（按 Esc 取消即可）。
3. 先把 Orca 窗口最小化。Bot 回完弹通知，正文是它回复的第一句；趁横幅还在点它：Orca 回到前台并打开那个对话。
4. 双击后松开（免按），说一句，再点一下录音热键：直接发出。再双击、第二下按住（超过约半秒）说一句较长的话，松手后立刻按 Esc：不发出（提交点前后的精确边界由单元测试判定）。
5. 三击说一句：照常翻译贴字。单击、长按照常听写贴字。

（「Orca 没开」「不确定是否发出」等分支和历史记录的目标应用为空由单元测试覆盖。）

## 5. 文案表（VoiceX 只有简中、英文）

| 键 | 位置 | 简中 | 英文 |
| --- | --- | --- | --- |
| input.aiDispatchTrigger | 热键区块设置项 | AI 派发触发方式 | AI dispatch trigger |
| input.aiDispatchTarget | 热键区块设置项 | 发给 | Send to |
| input.tripleTap | 下拉选项 | 三击热键 | Triple-tap hotkey |
| input.usedByTranslation | 下拉选项后缀 | （已用于翻译） | (used by translation) |
| input.usedByAiDispatch | 下拉选项后缀 | （已用于 AI 派发） | (used by AI dispatch) |
| input.tapWindow | 原「双击时间窗口」改名 | 连击时间窗口 | Multi-tap window |
| input.gestureTripleTap | 手势标签（复用现有 `input.gestureDoubleTap` 等） | 三击 | Triple-tap |
| input.actionAiDispatch | 手势标签动作 | AI 派发 | AI dispatch |
| input.translationTriggerNote / doubleTapWindowNote / LLM 页双击说明 | 现有说明 | 改成不写次数的说法，或删除；不加新解释 | 同左 |
| input.targetOffline | 「发给」下方（出错类） | Orca 没在运行，列表无法刷新 | Orca isn't running. Can't refresh the list. |
| dispatchChip | 悬浮窗标签 | → {bot} | → {bot} |
| dispatchSent | 悬浮窗 | 已发给 {bot} | Sent to {bot} |
| dispatchFailOrca | 悬浮窗（出错） | 没发出去：Orca 没在运行 | Not sent: Orca isn't running. |
| dispatchFailBot | 悬浮窗（出错） | 没发出去：找不到 {bot} | Not sent: can't find {bot}. |
| dispatchFailOther | 悬浮窗（出错） | 没发出去 | Not sent. |
| dispatchUncertain | 悬浮窗（出错） | 不确定发出去没有，去 Orca 看一下 | Not sure it was sent. Check Orca. |
| dispatchCopiedSuffix | 以上出错提示后缀，仅复制成功时 | ，文字已复制 | Text copied. |
| notify.replyTitle（Rust 侧） | 系统通知标题 | {bot} | {bot} |
| notify.replyUnbound（Rust 侧） | 系统通知正文 | 回完了，去 Orca 看 | Done. Check Orca for the reply. |
| notify.timeout（Rust 侧） | 系统通知正文 | 还在处理，结果去 Orca 看 | Still working. Check Orca for the result. |
| notify.failed（Rust 侧） | 系统通知正文 | 这次没回成功，去 Orca 看看 | The reply didn't finish. Check Orca. |

（`dispatch*` 在 `hud.ts` 里是无前缀扁平键；`notify.*` 在 Rust 侧；`input.*` 中英文对齐过 check-i18n。英文后缀拼接时前面加空格。）

## 修订记录

- 修订 1（预审 NEEDS_CHANGES 裁决）：公开版脱敏；模式成对覆盖、目标在升级时固定、按实际时长结算按住；唯一提交点与「不确定」状态；通知按请求核对 outcome 并绑定本轮回复；默认改为与官方一致、由用户开启 AI 派发；LLM 页双击说明一并改写；保存串行与失败恢复；仅复制成功才说已复制；argv 测试与日志不含全文；跨平台编译隔离；阶段 1 仅 debug + 临时目录，阶段 2 候选包、换装授权与一致备份、`-SkipTrust`；实测补设置持久化、提示期间立即重录、处理中取消。
- 修订 2（复审两轮熔断，架构师强裁放行并同时采纳复审全部意见）：通知首句改保守绑定（文本在窗口内唯一、其后无 user、取最后一条 assistant），否则通用通知；反向配置写明两行预期；首次初始化从官方字段现值继承；未选目标时派发档视为无绑定，删去「没选目标」失败提示；按住时长用 Hook 采样的单调时间；实测第 1 步改为先开翻译总开关、先改三击再选双击，第 4 步明确按住后松手立刻取消；项目档案删去旧上线顺序。
