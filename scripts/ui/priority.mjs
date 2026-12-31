// クリック時の自動スクロールで、見えていない判断材料や操作を見逃さない。
const question = [".drawer-focus-text", ".brief-facts", ".decision-choice", ".drawer textarea[data-jump=reply]", ".reply-actions button"];
const permission = [".appr-operation", ".appr-summary", ".appr-reason", ".appr-actions .btn-primary", ".appr-actions .btn-ghost"];
const approve = [...permission, ".drawer-diff-summary"];
const fileRequest = [...permission, ".appr-summary strong", ".appr-summary span", ".appr-location", ".appr-prior", ".appr-read label", ".appr-waiting button"];
const grants = [".read-toggle", ".read-grants > p", ".read-grant bdi", ".read-grant .num", ".read-grant button"];
const editor = [".ob-hand-doc h3", ".ob-hand-scope", ".ob-hand textarea", ".ob-hand .settings-actions .btn-primary"];
const stage = [".prc-head .prc-note",".phr-tabs [aria-selected=true]",".phr-stage-bar input[aria-label='段階の名前']", ".phr-panel textarea[aria-label$='の作業フローの基本']", ".prc-actions button"];
const trace = [".rl-item.is-open .rl-row", ".rl-item.is-open .rl-step-name", ".rl-item.is-open .rl-in",".wf-node.on-trace .wf-log-link[aria-expanded=true]"];
const branch = [".wf-crumb.is-here", "button.wf-crumb", ".wf-help-button + button", ".rl-toggle", ".rl-sum"];
const nodes = (...names) => names.map(id => `.wf-node[data-node-id="${id}"] .wf-node-title`);
const chatLine = ".ob-chat .ob-line[data-here]:not(.is-old) .msg-assistant";
const onboarding = [chatLine, ".ob-actions .btn-primary"];
const ask = [chatLine, ".ob-actions .ob-row button[title]",".ob-actions .composer textarea",".ob-actions .send-btn",".ob-scene .phr-tab[aria-selected=true]"];
const firstRule = [".ob-scene .phr-tab[aria-selected=true]", ".ob-stg .prc-item:first-child .prc-title", ".ob-stg .prc-item:first-child .prc-how"];
const reservation = ['.attention-list [data-ticket="9"] .tcard-focus-text', '.attention-list [data-ticket="9"] .tcard-answer',
  ".resume-together", ".resume-together [data-ticket]", ".resume-together input[type=checkbox]", ".resume-together .btn-primary"];
const reservationResult = ['.attention-list [data-ticket="9"] .tcard-focus-text', '.attention-list [data-ticket="19"] .tcard-sub',
    '.attention-list [data-ticket="19"] .tcard-answer', '.bcols [data-ticket="13"] .tcard-focus-text', '.bcols [data-ticket="18"] .tcard-focus-text'];
const startTicket = [".drawer-focus-text",".drawer-wait",".drawer textarea[data-jump=reply]",".reply-actions button"];
const workspaceLocation = [".workspace-location summary", ".workspace-location dd bdi", ".workspace-location button"];
const reviewFile = [".diff-file-btn.is-active", ".diff-live"];
const reviewEditor = [...reviewFile, ".diff-comment textarea:focus"];
const reviewBatch = [...reviewFile, ".diff-file-btn .diff-count", ".diff-send:enabled"];
// 入口で見比べる各列の先頭と、本人が判断する実際の問い。ボタンが見えるだけでは足りない。
const firstLook = [
  ".bcol-head", ".bcol-expand", ".attention-list .tcard-answer", ".chat-entry textarea",
  ...[12, 9, 16, 13, 15].flatMap(id => [".tcard-title", ".tcard-focus-text"].map(
    part => `[data-ticket="${id}"] ${part}`)),
];

export const priorities = {
  "workspace-start":[...startTicket, ".workspace-choice label"],
  "workspace-selected":[...startTicket, ".workspace-choice label", ".workspace-preview dd", ".workspace-preview p"],
  "workspace-running":[".drawer-focus-text",".drawer textarea[data-jump=reply]",".workspace-location summary"],
  "workspace-location":[".drawer-focus-text", ...workspaceLocation],
  "workspace-restart":[".drawer-focus-text",".workspace-location summary",".drawer textarea[data-jump=reply]",".reply-actions button"],
  "workspace-error":[...startTicket, ".workspace-location summary", ".drawer .inline-error"],
  "workspace-detected":[".drawer-focus-text", ...workspaceLocation],
  "workspace-missing":[".workspace-problem [role=alert]",".workspace-problem dd bdi",".workspace-problem .btn"],
  "workspace-plain":startTicket,
  "worktree-list":[".approval-ticket .tcard-focus-text",".approval-ticket .tcard-sub",".approval-ticket .tcard-answer"],
  "worktree-board":[".approval-ticket .tcard-focus-text",".approval-ticket .tcard-sub",".approval-ticket .tcard-answer"],
  "worktree-updates":[".update-ticket .update-question",".update-ticket .update-state"],
  "worktree-create":[...permission,".appr-subject",".appr-change",".appr-purpose"],
  "worktree-verify":[...permission,".appr-subject",".appr-purpose"],
  "worktree-history":[".ev-decision summary",".ev-decision summary .ev-target"],
  "worktree-history-open":[".ev-decision details[open] summary",".ev-decision details[open] pre"],
  "worktree-path":[...permission,".appr-subject",".appr-location",".appr-change",".appr-purpose",".drawer-more > summary",".status-history > summary"],
  "worktree-extra":[...permission,".appr-subject",".appr-location"],
  "worktree-unknown":[...permission,".appr-raw",".appr-location"],
  "worktree-mixed":[...permission,".appr-purpose"],
  "mini-worktree":[".mini-approval__operation",".mini-approval__subject",".mini-approval__change",".mini-approval__summary",".mini-approval__target",".mini-approval__actions button"],
  "mini-worktree-path":[".mini-approval__operation",".mini-approval__subject",".mini-approval__change",".mini-approval__cwd","#mini-read-more",".mini-approval__actions button"],
  "mini-worktree-path-end":[".mini-approval__summary",".mini-approval__target",".mini-approval__actions button"],
  "mini-worktree-long":[".mini-approval__operation",".mini-approval__subject",".mini-approval__change","#mini-read-more",".mini-approval__actions button"],
  "mini-worktree-end":[".mini-approval__summary",".mini-approval__target",".mini-approval__actions button"],
  "reserve-group":reservation,
  "reserve-late-updates":[".update-state",".update-question"],
  "reserve-updates":[...reservation, ".attention-notices button",".resume-timing time"],
  "reserve-mixed":['.update-ticket[data-ticket="9"] .update-question',".update-filter select",".resume-timing time",".resume-together input",".resume-together [data-ticket]",".resume-together .btn-primary"],
  "reserve-mixed-result":[".board-updates summary b",'.update-ticket[data-ticket="9"] .update-question',
    '.update-ticket[data-ticket="19"] .update-question','.update-ticket[data-ticket="13"] .update-state',
    '.update-ticket[data-ticket="18"] .update-state'],
  "notice-question":[".attention-list .bcol-head",'.attention-list [data-ticket="9"] .tcard-focus-text','.attention-list [data-ticket="9"] .tcard-answer',".attention-notices button"],
  "reserve-effort":[".effort-result", ".effort-list > button"],
  "reserve-pick":reservation,
  "reserve-group-detail":['.attention-list [data-ticket="9"]', ".resume-together [data-ticket]", ".drawer-title", ".drawer-focus-text", ".pause-reason", ".schedule-resume"],
  "reserve-arrival-detail":[".drawer-title", ".drawer-focus-text", ".resume-reservation > span", ".resume-reservation > button"],
  "reserve-result":reservationResult,
  "reserve-unread-result":[...reservationResult, ".attention-notices button"],
  "other-stage":["#dev-finding-12", ".dev-cell[aria-expanded=true]", ".dev-row-detail .ckp-headline", ".dev-row-detail .ck-item > details > summary", ".dev-action[aria-label='操作を確認 #12']"],
  "pr-human":[".prv-row-main[aria-pressed=true] .prv-stage-pill", ".prv-detail-pr-title", ".prv-detail-title .btn-primary", ".prv-item-human .prv-fix", ".prv-item-human .prv-evidence", ".prv-item-human .prv-method > summary", ".prv-detail-links button"],
  "pr-before-merge-detail":[".drawer-title", ".pre-merge-head", ".pre-merge .btn-primary", ".pre-merge .drawer-focus-text", ".pre-merge .brief-facts", ".pre-merge .result-body summary"],
  "review-reported":['.bcol-done [data-ticket="31"] .tcard-title', '.bcol-done [data-ticket="31"] .tcard-focus-text', ".board-updates > summary"],
  "review-update":['.update-ticket[data-ticket="31"]', ".update-state", ".update-question", ".board-updates footer button"],
  "review-unconfirmed":[".drawer-title", ".pre-merge-head", ".pre-merge .drawer-focus-text", ".pre-merge .result-body summary"],
  "question-arrived":question,
  "question-with-draft":[...question, ".task-brief form [role=alert] button"],
  phases:[...stage, ".phr-verifier select", ".phr-panel select[aria-label$='の pstack 手順']"],
  checklist:[...stage, ".prv-toolbar-note", ".phr-panel > .prc-note"],
  workflow:[".wf-canvas[data-level=''] .wf-node-title", ".wf-kind-function .wf-enter", ".wf-node[data-state=running] .wf-log-link", ".rl-item:first-child .rl-row", ".wf-add > button"],
  "add-node":[".wf-add > button[aria-expanded=true]", ".wf-menu-head", ".wf-menu-item"],
  help:[".wf-inspector .wf-insp > .settings-note",".wf-help > li:first-child", ".wf-help > li:nth-child(2)",".wf-inspector .wf-close"],
  inspector:[".wf-node.is-selected .wf-node-title",".wf-insp-head h2",".wf-insp-head [role=switch]",".wf-sec[aria-label='設定'] input", ".wf-sec[aria-label='設定'] select",".wf-save button",".wf-close"],
  log:[...trace,".rl-item.is-open .rl-acts li:last-child"],
  "completed-log":[...trace, ".wf-node[data-node-id=organize].on-trace .wf-log-link", ".rl-item.is-open .rl-step-text"],
  "failed-log":[...trace,".rl-item.is-open.is-error .rl-text", ".rl-item.is-open .rl-acts li:last-child",".wf-node[data-state=error].on-trace .wf-node-title"],
  collect:[...branch,".wf-canvas[data-level=collect] .wf-node-title"],
  organize:[...branch,".wf-canvas[data-level=organize] .wf-node-title"],
  execute:[...branch,".wf-canvas[data-level=execute] .wf-node-title"],
  "collect-full":[...branch,...nodes("requested","fix_done_look","github","new_work")],
  "organize-full":[...branch,...nodes("starting","retrying","pr_loop"),".wf-node:is([data-node-id=starting],[data-node-id=retrying],[data-node-id=pr_loop]) .wf-enter"],
  "execute-full":[...branch,...nodes("x_in","ready","stages"),"[data-node-id=stages] .wf-enter"],
  "setup-0":onboarding,
  "setup-1":[...onboarding,".ob-docsec > h3",".ob-docsec > .settings-note",".ob-doc .ob-sec"],
  "setup-2":[...onboarding,".ob-docsec > h3",".ob-docsec .settings-note",".ob-docsec button[aria-expanded=false]",".ob-scope dt",".ob-scope dd"],
  "setup-policy-full":[...onboarding,".ob-docsec > h3",".ob-docsec .settings-note",".ob-docsec button[aria-expanded=true]",".ob-doc[role=textbox]"],
  "setup-policy-motion":[chatLine,".ob-docsec > h3",".ob-docsec .settings-note",".ob-docsec .ob-line:has(.settings-edited)",".ob-actions .composer textarea",".ob-actions .ob-row button[title]"],
  "setup-policy-added":[chatLine,".ob-docsec > h3",".ob-docsec .settings-note",".ob-docsec .ob-line:has(.settings-edited)",".ob-actions .composer textarea",".ob-actions .ob-row button[title]"],
  "setup-policy-long":[...onboarding,".ob-docsec > h3",".ob-docsec .settings-note",".ob-doc[role=textbox]",".ob-doc .ob-line:last-child"],
  "setup-3":[...onboarding,".ob-scene .wf-node-title"],
  "setup-4":[...onboarding, ...firstRule,".ob-ticket .dev-row-grid"],
  "setup-finish-0":[...onboarding,...firstRule,".ob-stg [data-k=flow]"],
  "setup-finish-1":[...ask,".ob-stg [data-k=caution] [data-ans]"],
  "setup-finish-2":[...ask,".ob-stg .prc-title[data-ans]",".ob-stg .prc-how[data-ans]"],
  "setup-finish-3":[...ask,".ob-scene .phr-tab"],
  "setup-finish-4":[...onboarding,".ob-scene .attention-list .tcard-focus-text"],
  "setup-finish-5":[".chat-log > .msg-assistant:last-child",".composer textarea",".composer .send-btn",".attention-list .tcard-focus-text",".attention-list .tcard-answer"],
  actions:[".drawer-actions .btn"],
  consult:[".composer-target > span",".composer textarea",".send-btn"],
  "single-file":[".diff-single", ".diff-main .diff-hunk:first-child .diff-hunk-head"],
  reject:[".appr-summary", ".appr-reject [aria-label='却下の理由（任意）']", ".appr-reject .btn-danger"],
  command:approve,
  "read-request":[".file-request .tcard-focus-text", ".file-target strong", ".file-target span", ".approval-ticket .tcard-sub", ".approval-ticket .tcard-answer"],
  "edit-arrives":[".approval-kind", ".approval-kind bdi", ".drawer-focus-text", ".drawer [data-jump=reply]"],
  "edit-denied":[".drawer-focus-text", ".brief-pending [role=status]", ".brief-pending [data-instruction-id] p", ".brief-pending button"],
  "edit-on-board":["[data-ticket=\"18\"] .tcard-title","[data-ticket=\"18\"] .tcard-dispatch","[data-ticket=\"18\"] .tcard-focus-text"],
  "edit-sent":["[data-ticket=\"18\"] .tcard-title","[data-ticket=\"18\"] .tcard-sent","[data-ticket=\"18\"] .tcard-focus-text"],
  "edit-gutter":["[data-ticket=\"18\"] .tcard-title","[data-ticket=\"18\"] .tcard-sent","[data-ticket=\"18\"] .tcard-focus-text"],
  "edit-progress":['[data-ticket="18"] .tcard-sent[data-reported]', "[data-ticket=\"18\"] .tcard-title","[data-ticket=\"18\"] .tcard-focus-text"],
  "edit-unconfirmed":[".drawer-focus-text",".from-user > span",".from-user p"],
  "edit-withdrawn":[".drawer-focus-text",".from-user > span",".from-user p"],
  "file-consent":[".appr-reason", ".appr-compare"],
  "file-notice":['[data-ticket="18"] .tcard-focus-text', '[data-ticket="18"] .tcard-sub', '[data-ticket="18"] .tcard-answer', ".file-notice .link-btn"],
  "file-same":[".drawer-focus-text", ".file-result strong", ".file-result bdi", ".file-direction p"],
  "file-reread":[".file-result strong", ".file-result bdi", ".file-first", ".file-basis", ".file-limit", ".file-direction p", ".file-review", ".drawer-focus-text"],
  "file-stale":[".file-result strong", ".file-result bdi", ".file-first", ".file-basis", ".file-locus .file-caption", ".file-limit", ".file-direction p", ".file-recheck", ".file-review", ".drawer-focus-text"],
  "file-unconfirmed":[".file-result strong", ".file-result bdi", ".file-timing", ".file-direction p", ".file-recheck", ".file-review", ".drawer-focus-text"],
  "file-consult":[".composer-target", ".composer textarea:focus", ".send-btn"],
  "file-changed":[".file-result strong", ".file-result bdi", ".file-first", ".file-limit", ".file-direction p", ".file-review", ".drawer-focus-text"],
  "file-unknown":[".file-result strong", ".file-result bdi", ".file-direction p", ".drawer-focus-text"],
  "file-report":[".file-result strong", ".check-toggle", ".verification-list > li"],
  "file-reviewed":[".file-outcome [role=status]", ".drawer-focus-text", ".attention-list .bcol-head", '.attention-list [data-ticket="9"]', '.attention-list [data-ticket="35"]', '.bcol-done [data-ticket="18"][aria-current=true]'],
  "file-back":["[data-ticket=\"18\"] .tcard-title", "[data-ticket=\"18\"] .tcard-sub"],
  "edit-relayed":[".drawer-focus-text", ".from-user > span", ".from-user p"],
  "edit-return":[".file-request .tcard-focus-text", ".file-target strong", ".file-target span", ".approval-ticket .tcard-sub", ".file-scope", ".approval-ticket .tcard-answer"],
  "read-active":[".drawer-title", ".drawer-focus-text", ".read-toggle"],
  "read-first":[...grants, ".drawer-focus-text"],
  "write-file":[...permission, ".appr-plan", ".appr-summary strong", ".appr-location", ".appr-prior"],
  "read-edit":[...permission, ".appr-plan", ".appr-scope-note", ".appr-summary strong", ".read-toggle"],
  "read-composing":[".appr-operation", ".appr-summary", ".appr-plan", ".appr-reason", ".appr-actions .btn-danger"],
  "read-while-editing":[...grants, ".appr-plan", ".appr-operation", ".appr-summary", ".appr-reason", ".appr-actions .btn-danger"],
  "read-again":[...permission, ".appr-read input", ".previous-decision > span", ".previous-decision > blockquote", ".previous-decision summary"],
  "repeat-edit":[...permission, ".previous-decision", ".appr-plan"],
  "repeat-compare":[...permission, ".previous-decision blockquote", ".previous-decision summary", ".appr-plan"],
  "repeat-write":[...permission, ".previous-decision", ".appr-plan"],
  "mini-reread":[".mini-approval__operation", ".mini-approval__filename", ".mini-approval__read label", ".previous-decision", ".mini-approval__actions button"],
  "read-manage":[...grants, ".drawer-title"],
  "read-failure":[...grants, ".read-grant [role=alert]"],
  "approval-files":fileRequest,
  "approval-scope":[...fileRequest, ".appr-read small"],
  "approval-draft":[".appr-operation", ".appr-summary", ".appr-location", ".appr-reason", ".appr-actions .btn-danger", ".appr-waiting button"],
  "approval-opencode":[...permission, ".appr-relation", ".appr-location", ".drawer-diff-summary"],
  "approval-standalone":[".appr-about", ".appr-operation", ".appr-summary", ".appr-actions .btn-primary", ".appr-actions .btn-ghost", ".appr-waiting button"],
  "approval-standalone-reply":[".appr-about", ".appr-summary", ".appr-reason", ".appr-actions .btn-danger"],
  "approval-list":[".approval-ticket .tcard-focus", ".approval-ticket .tcard-sub", ".approval-ticket .tcard-answer"],
  "approval-codex":[...approve, ".appr-location", ".appr-purpose"],
  changes:[".diff-file-btn.is-active", ".diff-main .diff-hunk:first-child .diff-hunk-head"],
  "line-question":[...reviewEditor, ".diff-line-add .diff-code"],
  "diff-live":[...reviewFile, ".diff-ask", ".diff-line-del .diff-code", ".diff-line-add .diff-code"],
  "diff-long-end":[...reviewEditor, ".diff-line-add .diff-code", ".diff-send:enabled", ".diff-comment-remove"],
  "diff-long-start":[...reviewEditor, ".diff-line-add .diff-code", ".diff-send:enabled", ".diff-comment-remove"],
  "diff-edit":[...reviewEditor, ".diff-line-add .diff-code", ".diff-send:enabled", ".diff-comment-remove"],
  "diff-batch":[...reviewBatch, ".diff-draft"],
  "diff-problem":[...reviewBatch, ".diff-problem", ".diff-draft"],
  "diff-changed":[...reviewFile, ".diff-detached strong", ".diff-unplaced .diff-body-text", ".diff-unplaced button", ".diff-send:disabled", ".diff-hunk:first-child .diff-code"],
  "diff-rebound":[...reviewEditor, ".diff-send:enabled", ".diff-hunk:first-child .diff-code"],
  "diff-submitted":[".diff-file-btn.is-active", ".diff-submitted span", ".diff-count.registered"],
  "diff-accepted":[".diff-file-btn.is-active", ".diff-submitted span", ".diff-submitted button"],
  empty:[".board-empty",".composer textarea"],
  startup:[".startup-waits summary", ".startup-waits section p", ".startup-waits section button", ".startup-waits .btn"],
  history:[".status-history[open] summary", ".status-history li"],
  reports:['[data-ticket="103"] .tcard-focus-text'],
  "report-full":[".drawer-focus .brief-long[open] summary", ".drawer-title"],
  "decision-switch":['[data-ticket="12"] .approval-kind','[data-ticket="35"] .tcard-focus',...question],
  "completed-return":['.bcol-done [data-ticket="17"] .tcard-title','.bcol-done [data-ticket="17"] .tcard-focus'],
  "recover-draft":[".delivery-issues strong",".original-instruction summary",".drawer textarea[data-jump=reply]:focus",".reply-actions button"],
  "from-mini":[".drawer-title",".delivery-issues strong",".delivery-issues button",".drawer textarea[data-jump=reply]"],
  "limit-board":[".attention-list .tcard-focus",".attention-list .tcard-sub",".attention-list .tcard-answer"],
  "limit-reopened-board":[".attention-list .tcard-focus",".attention-list .tcard-sub",".attention-list .tcard-answer"],
  "limit-reopened-unknown-board":[".attention-list .tcard-title",".attention-list .tcard-focus",".attention-list .tcard-sub",".attention-list .tcard-answer"],
  "limit-reopened-unknown":[".drawer-focus-text",".pause-reason",".decision-receipt",".resume-form button[type=submit]"],
  "limit-reset":[".drawer-focus-text",".pause-reason",".decision-receipt",".schedule-resume",".resume-form button[type=submit]"],
  "limit-reopened":[".drawer-focus-text",".pause-reason",".decision-receipt",".schedule-resume",".resume-form button[type=submit]"],
  "limit-scheduled":[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".decision-receipt"],
  "limit-rebooked":[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".decision-receipt"],
  "limit-unknown":[".drawer-focus-text",".pause-reason",".resume-form button[type=submit]"],
  "reserve-wait":[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".decision-receipt"],
  "reserve-workspace":[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".workspace-wait p",".workspace-wait dl",".decision-match"],
  "workspace-cancelled":[".drawer-focus-text",".workspace-problem p",".workspace-problem dl",".workspace-problem button",".decision-match"],
  "reserve-attention":['.attention-list [data-ticket="13"] .tcard-focus-text','.attention-list [data-ticket="13"] .tcard-automatic'],
  "reserve-moved":[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".decision-receipt"],
  "reserve-late":[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".decision-receipt"],
  "after-close":[".drawer-focus-text",".pause-reason",".resume-form button[type=submit]"],
  "lost-feedback":[".delivery-issues strong",".delivery-issues button",".drawer textarea[data-jump=reply]"],
  "quiet-worker":[".brief-event[role=status]",".drawer textarea[data-jump=reply]"],
  "quiet-sent":[".brief-event[role=status]",".brief-pending",".brief-pending button"],
  returning:['.attention-list [data-ticket="15"] .tcard-focus','[data-ticket="13"] .tcard-sub',".board-updates summary"],
  assistant:[".composer textarea",".send-btn"],
  blocked:[".drawer-focus-text",".drawer-wait",".drawer textarea[data-jump=reply]",".reply-actions button"],
  todo:[".drawer-focus-text",".drawer-wait",".drawer textarea[data-jump=reply]",".reply-actions button"],
  own:[".drawer-focus-text",".drawer-finish"],
  done:[".drawer-focus-text",".drawer-title"],
  properties:[".drawer-more[open] summary",".drawer-props"],
  "throttled-chat":[".msg-activity",".composer textarea"],
  "mini-approval":[".mini-approval__summary", ".mini-approval__target", ".mini-approval__actions button"],
  "mini-long-command":[".mini-approval__operation", ".mini-approval__line:first-child", "#mini-read-more", ".mini-approval__actions button"],
  "mini-command-end":[".mini-approval__line:last-child", ".mini-approval__target", ".mini-approval__actions button"],
  "mini-command":[".mini-approval__operation", ".mini-approval__summary", ".mini-approval__why", ".mini-approval__cwd", ".mini-approval__actions button"],
  "mini-write":[".mini-approval__operation", ".mini-approval__plan", ".mini-approval__filename", ".mini-approval__relation", ".mini-approval__actions button"],
  "mini-compare":[".mini-approval__reason", ".mini-approval__compare", ".mini-approval__actions button"],
  "mini-edit":[".mini-approval__operation", ".mini-approval__plan", ".mini-approval__scope", ".mini-approval__filename", ".mini-approval__relation", ".mini-approval__actions button"],
  "mini-scope":[".mini-approval__operation", ".mini-approval__filename", ".mini-approval__read label", ".mini-approval__read p", ".mini-approval__actions button"],
  "mini-file":[".mini-approval__read label", ".mini-approval__operation", ".mini-approval__summary", ".mini-approval__filename", ".mini-approval__relation", ".mini-approval__actions button"],
  "mini-reject":[".mini-approval__reason",".mini-approval__actions button"],
  "mini-throttled":[".mini-resume .mini-text",".mini-ticket",".mini-resume-note"],
  "mini-source":[".mini-difference .mini-line", ".mini-difference bdi", ".mini-difference .mini-ticket", ".mini-difference .mini-resume-note"],
  "mini-difference":[".mini-difference .mini-line", ".mini-difference bdi", ".mini-difference .mini-ticket", ".mini-difference .mini-resume-note"],
  "mini-delivery":[".mini-delivery .mini-ticket",".mini-delivery-count"],
  "mini-reserve":[".mini-retry-at .mini-text",".mini-ticket"],
  "mini-reopened-unknown":[".mini-resume .mini-text",".mini-ticket",".mini-resume-note"],
  "mini-mixed":['.mini-bubble--needs [data-ticket="9"]', ".mini-line .mini-text", ".mini-resume-note"],
  "mini-late":['.mini-bubble--late [data-ticket="13"]', ".mini-resume .mini-line", ".mini-ticket", ".mini-timing span"],
  "mini-running":[".mini-bubble--headline .mini-line"],
  "mini-quiet":[".mini-quiet .mini-line", ".mini-quiet-count", ".mini-ticket", ".mini-open-ticket"],
  "mini-await":[".mini-quiet .mini-line", ".mini-quiet-count", ".mini-ticket", ".mini-open-ticket"],
  "finding-discarded":[".drawer-focus-text",".brief-facts .finding-name",".brief-facts dd p",".drawer textarea"],
  "finding-selected":[".drawer-focus-text",".brief-facts .finding-name",".brief-facts dd p",".drawer textarea"],
  "finding-board":[".attention-list .tcard-focus-text",".attention-list .tcard-sub"],
  "finding-question":[".drawer-focus-text",".brief-facts .finding-name",".finding-origin summary",".drawer textarea",".reply-actions .btn-primary"],
  "finding-context":[".drawer-focus-text",".finding-origin p",".drawer textarea",".reply-actions .btn-primary"],
  "report-overview":['[data-ticket="8"] .tcard-title','[data-ticket="8"] .tcard-focus-text'],
  "report-dense":[".drawer-focus-text",".result-body summary"],
  "report-source":[".drawer-head .selection-quote",".result-body p"],
  "report-consult":[".composer-target",".composer textarea:focus"],
  "worker-source":[".drawer-head .selection-quote",'.from-worker p[data-quote-source]'],
  "worker-excerpt":[".reply-quote .selected-excerpt",".drawer textarea[data-jump=reply]:focus",".reply-actions .btn-primary"],
  "worker-cited":[".brief-pending .quoted-reply p"],
  "review-source":[".drawer-head .selection-quote",".pre-merge .result-body p"],
  "finished-excerpt":[".result-report .drawer-focus-text",".finished-draft p",".finished-draft .btn-primary"],
  "report-lead":[".drawer-focus-text",".result-body summary"],
  "recovered-message":[".drawer-running .drawer-focus-text",'.board-content [data-ticket="15"][aria-current=true]',".board-return, body:not(:has(.board-return)) .attention-list .bcol-head"],
  "recovered-list":['.bcol-running [data-ticket="15"]', ".attention-list .bcol-head",".attention-list [data-ticket]"],
  "attention-away":[".board-return",'.bcol-todo [data-ticket="16"]'],
  "attention-back":[".attention-list .bcol-head:focus",".attention-list [data-ticket]"],
  "finished-draft":[".drawer-focus-text",".finished-draft p",".finished-draft button"],
  "draft-to-consult":[".composer-target > span",".composer textarea:focus",".send-btn"],
  "mini-retry":[".mini-retry-at .mini-text",".mini-ticket",".mini-resume-note"],
  "mini-question":[".mini-line .mini-text"],
  "mini-idle":[".mini-line"],
  effort:[".effort-result",".effort-list-head select",".effort-breakdown > summary",".effort-list > button:first-child",".effort-reason.is-issue"],
  "effort-detail":[".effort-result",".effort-list-head select",".effort-breakdown[open] > p",".effort-breakdown[open] > details > summary"],
  "effort-independent":[".effort-result",".effort-list-head select",".effort-list > button",".effort-list .effort-reason"],
  settings:[".settings-provider select",".settings-provider + .settings-note",".settings-model select",".settings-model button",".settings-pstack [role=switch]","#pstack-state",".settings-work > button"],
  pstack:[".settings-pstack [role=switch]","#pstack-state",".pstack-details[open] > p",".pstack-details[open] > section > h4",".pstack-details[open] > section > dl > div:first-child"],
  customize:[".ob-four-open",".ob-four > .settings-section", ".ob-chat[data-turn=ask] .composer textarea", ".ob-chat .send-btn"],
  "edit-flow":[".ob-hand-flow .wf-node-title",".ob-hand-flow .wf-enter",".ob-hand-flow .wf-add > button",".ob-hand-flow .wf-save button"],
  "edit-phases":[".prc-head .prc-note",".ob-hand-stages .phr-tabs [aria-selected=true]",".ob-hand-stages .phr-stage-bar input",".ob-hand-stages .phr-verifier select",".ob-hand-stages select[aria-label$='の pstack 手順']",".ob-hand-stages textarea[aria-label$='の作業フローの基本']",".ob-hand-stages .prc-actions .btn-primary"],
  board: [...firstLook, '.bcols [data-ticket="41"] .tcard-foot .pill'],
  "long-board": firstLook,
  question, answer:question, "long-question":question, "long-answer":question,
  approval:approve, "long-approval":approve, "dev-approval":approve,
  "pr-chat":[".composer-target > span",".composer textarea",".send-btn"],
  "pr-review":[".review-decision .btn-primary"],
  review:[".review-decision .btn-primary"],
  confirm:[".manual-review .btn-danger"],
  running:[".drawer .drawer-focus-text", ".drawer textarea[data-jump=reply]"],
  queued:[".brief-pending", ".brief-pending button"],
  "throttled-worker":[".pause-reason",".resume-form textarea",".resume-form button"],
  resumed:[".drawer .drawer-focus-text", ".drawer textarea[data-jump=reply]"],
  profile:editor, policy:[...editor, ".ob-hand-policy .prompt-editor > .settings-note:first-child"],
  updates:['[data-ticket="13"] .tcard-sub','[data-ticket="13"] .tcard-foot'],
  handover:[".attention-list .tcard-focus-text",".attention-list .board-resume",".board-updates > summary",".bcol-done .tcard:first-child .tcard-focus-text"],
  "manual-resume":[".attention-list .tcard-focus-text",".attention-list .tcard-sub",".board-resume"],
  "direct-resumed":['.bcol-running [data-ticket="13"] .tcard-focus-text'],
  reserve:[".drawer-focus-text",".decision-receipt",".decision-question",".decision-match",".schedule-resume",".resume-form .btn-primary"],
  "reserved-list":[".tcard-focus-text",".tcard-sub"],
  reserved:[".drawer-focus-text",".resume-reservation span",".resume-reservation button",".decision-receipt"],
  "reserve-expired":[".drawer-focus-text",".pause-reason",".decision-question",".schedule-resume",".resume-form .btn-primary"],
  "reserve-context":[".decision-record summary",".decision-record li"],
  "reservation-receipt":[".drawer-focus-text",".decision-receipt",".schedule-resume",".resume-form .btn-primary"],
  "auto-retry":[".tcard-focus-text",".tcard-sub"],
  "auto-retry-detail":[".drawer-focus-text",".retry-condition",".drawer-line"],
  "retry-held":[".tcard-focus-text",".tcard-automatic"],
  "handover-updates":[".update-question",".update-ticket .update-state"],
  plan:[".drawer-planning .prc-actions button", ".drawer-planning .phr-from-library"],
  "plan-stage":[".drawer-planning .prc-actions button",".drawer-planning .phr-tabs [aria-selected=true]"],
  "update-list":[".update-ticket .delivery-count",".update-ticket .update-answer",".board-updates > summary"],
  undelivered:[".delivery-issues article p",".delivery-issues article button"],
  "reply-read":[".brief-messages .from-worker",".brief-messages > button",".drawer textarea[data-jump=reply]"],
  "reply-seen":[".brief-messages .from-worker"],
  "missing-reply":[".drawer [role=alert] button"],
  "reply-to":[".reply-quote",".reply-quote button",".drawer textarea[data-jump=reply]",".reply-actions button"],
  "slash-guide":[".pstack-results [data-active=true]",".drawer textarea[data-jump=reply]"],
  "reply-guide":[".reply-quote",".guide-trigger",".drawer textarea[data-jump=reply]",".reply-actions button"],
  "reply-edit":[".instruction-edit textarea", ".instruction-edit .btn-primary", ".instruction-edit .quoted-reply summary"],
  "reply-queued":[".brief-pending", ".brief-pending button"],
  "workflow-name":['.wf-node[data-node-id="every_5min"] .wf-node-title',".wf-save [role=status]", ".wf-save button", ".wf-last-run", ".rl-empty"],
  "workflow-draft":[".wf-save [role=status]", ".wf-save button", ".wf-inspector input[type=text], .wf-inspector input:not([type])", ".wf-link-issue", ".wf-incoming select", ".wf-port-row select"],
  "workflow-connected":[".wf-incoming .wf-links li", ".wf-node.is-selected .wf-node-title", ".wf-save [role=status]", ".wf-save button", ".wf-port-row select"],
  "workflow-conflict":[".wf-conflict", ".wf-conflict button", ".wf-save button"],
  "pstack-usage":[".pstack-use[open] > summary",'.pstack-task[data-ticket-id="9"]','.pstack-task[data-ticket-id="13"]'],
  "guide-draft":[".drawer textarea[data-jump=reply]",".reply-actions button"],
  "pstack-audit":[".pstack-requests input",".pstack-results button[data-active=true]"],
  "pstack-audit-draft":[".guide-trigger",".drawer textarea[data-jump=reply]",".reply-actions button"],
  "worker-guides":[".pstack-requests input",".pstack-results button[data-active=true]"],
  pr:[".prv-detail-title .btn-primary", ".prv-item-human .prv-fix"],
  dev:[".dev-action[aria-label='操作を確認 #12']"],
  criteria:[".dev-action[aria-label='操作を確認 #12']"],
};

// IntersectionObserver は UI の重なりを判定しない。中央と角のクリック先も実測する。
async function visibleBeforeAction(selectors) {
  const issues = [];
  const groups = selectors.map(selector => [...document.querySelectorAll(selector)]);
  const hits = new Map();
  const all = groups.flat();
  if (all.length) await new Promise(done => {
    const observer = new IntersectionObserver(entries => {
      for (const entry of entries) hits.set(entry.target,entry.intersectionRatio);
      if (all.every(el => hits.has(el))) {
        observer.disconnect();
        done();
      }
    });
    all.forEach(el => observer.observe(el));
  });
  for (const [i,nodes] of groups.entries()) {
    const label = selectors[i];
    if (!nodes.length) issues.push("主情報がない " + label);
    for (const el of nodes) {
      const r = el.getBoundingClientRect();
      if (hits.get(el) < 0.999 || !r.width || !r.height ||
          !el.checkVisibility({opacityProperty:true, visibilityProperty:true})) {
        issues.push("初期表示で欠け " + label);
        continue;
      }
      const dx = Math.min(r.width/4, 6), dy = Math.min(r.height/4, 6);
      const points = [[r.x+r.width/2,r.y+r.height/2], [r.left+dx,r.top+dy],
        [r.right-dx,r.top+dy], [r.left+dx,r.bottom-dy], [r.right-dx,r.bottom-dy]];
      // 初回設定のボード見本は操作不可。重なりを測る同期処理の間だけ描画位置を照合する。
      const preview = el.closest(".ob-scene > .board[inert]");
      try {
        if (preview) preview.inert = false;
        if (points.some(([x,y]) => !el.contains(document.elementFromPoint(x,y)))) {
          issues.push("主情報を覆う要素 " + label);
        }
      } finally {
        if (preview) preview.inert = true;
      }
    }
  }
  return issues;
}

export async function checkPriority(page, name) {
  const selectors = priorities[name];
  const issues = selectors?.length ? await page.evaluate(visibleBeforeAction,selectors) : ["主情報と主操作の指定がない " + name];
  const ids = await page.locator(".board-content [data-ticket]").evaluateAll(nodes => nodes.map(n => n.dataset.ticket));
  if (ids.length !== new Set(ids).size) issues.push("同じ仕事の入口が重複 " + ids.filter((id,i) => ids.indexOf(id) !== i).join(","));
  if (name === "reply-read" && !await page.evaluate(() => {
    const size = sel => parseFloat(getComputedStyle(document.querySelector(sel)).fontSize);
    return size(".from-worker > p") > Math.max(size(".reply-targets p"),size(".drawer-focus-text"));
  })) issues.push("未読の返答より質問や進捗が目立つ");
  if (selectors === question) {
    if (await page.locator(".decision-choice").count() !== 2 ||
        await page.locator(".reply-actions button").count() !== 1 ||
        await page.locator(".reply-actions button").isEnabled() !== name.endsWith("answer")) {
      issues.push("回答候補または送信可否が不正");
    }
    if (!await page.evaluate(() => {
      const size = sel => parseFloat(getComputedStyle(document.querySelector(sel)).fontSize);
      return size(".drawer-focus-text") > size(".drawer-title") && size(".drawer-title") >= size(".drawer-status");
    })) issues.push("判断内容より付帯情報が目立つ");
  }
  if (name.endsWith("board") && await page.locator(".chat-log:visible").count()) issues.push("一覧が会話で狭まっている");
  if (await page.locator(".has-ticket[data-view=board] .tcard-answer:visible").count()) issues.push("一覧と詳細に操作が重複");
  return issues;
}

export async function verifyPriority(context) {
  const page = await context.newPage();
  try {
    await page.setContent(`<style>button{width:160px;height:40px;display:block}</style>
      <div style="overflow:hidden;height:24px"><button id="clip">回答して再開</button></div>
      <div style="position:relative;width:160px"><button id="cover">差分を確認</button>
      <div style="position:absolute;inset:0 0 0 80%">他</div></div>
      <button id="good"><span>承認</span></button>
      <section class="ob-scene" style="position:relative;width:160px">
        <div class="board" inert><button id="preview">見本</button><button id="covered-preview">見本</button></div>
        <div style="position:absolute;inset:41px 0 0 0">他</div>
      </section>
      <div class="board-content"><button data-ticket="1"></button><button data-ticket="1"></button></div>`);
    const missing = await checkPriority(page,"repeat");
    if (!missing.some(text => text.includes("重複"))) throw new Error("同じ仕事の重複を見逃した");
    if (!missing.some(text => text.includes("指定がない"))) throw new Error("主情報の検査がない画面が通過した");
    const preview = await page.evaluate(visibleBeforeAction, ["#preview","#covered-preview"]);
    if (preview.join("|") !== "主情報を覆う要素 #covered-preview" || !await page.locator(".board[inert]").count())
      throw new Error("見本の重なりを判別できないか操作禁止が外れた");
    const issues = await page.evaluate(visibleBeforeAction, ["#clip","#cover","#good","#absent"]);
    if (issues.join("|") !== "初期表示で欠け #clip|主情報を覆う要素 #cover|主情報がない #absent") {
      throw new Error("主操作の欠け・重なり・欠落を判別できない " + issues.join("|"));
    }
  } finally {
    await page.close();
  }
}
