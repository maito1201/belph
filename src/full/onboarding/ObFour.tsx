import type { CSSProperties } from "react";
import type { Catalog } from "../../api/types";
import { value } from "../workflowGraph";
import type { Change, ObFourProps, Personalization } from "./types";
import "../full.css";
import "./ob-doc.css";
import "./ob-hand.css";

/** 決める4つの名前と、初期設定で出す説明 */
const FOUR: [string, string][] = [
  ["業務の説明", "あなたの仕事がどこに来るか"],
  ["自走方針", "AI が確認なしで進めてよい範囲"],
  ["オートメーション", "Belph が5分ごとにやること"],
  ["段階と受け入れ要件", "仕事の段階と、終わりの条件"],
];

/** 変わった所が、4つのどれに当たるか */
const cellOf = (change: Change) => ({ profile: 0, policy: 1, node: 2, edge: 2, stage: 3, item: 3 })[change.kind];

const linesIn = (text: string) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/** 最上位の定期のきっかけの間隔（「5分ごと」）。無ければ空 */
function interval({ workflow }: Personalization, catalog: Catalog): string {
  const timer = workflow.nodes.find((n) => n.kind === "schedule" && !n.parent && n.enabled);
  const spec = catalog.kinds.find((k) => k.kind === "schedule");
  const every = spec?.fields.find((f) => f.key === "every");
  const unit = spec?.fields.find((f) => f.key === "unit");
  if (!timer || !every || !unit || unit.kind.type !== "select") return "";
  const chosen = value(timer, unit);
  return `${value(timer, every)}${unit.kind.options.find(([v]) => v === chosen)?.[1] ?? ""}ごと`;
}

/** 4つの今の内容を、1行ずつにまとめる。
 * 自走方針は行を数えるので、空（既定を使う）の時は、呼ぶ側で既定の文に置き換えてから渡す */
export function fourSummary(p: Personalization, catalog: Catalog): [string, string, string, string] {
  const profile = linesIn(p.settings.workProfile);
  const body = profile.filter((l) => !l.startsWith("#"));
  const at = profile.indexOf("## 役割");
  const role = at < 0 ? undefined : profile[at + 1];
  const policy = linesIn(p.settings.autoPrompts.autonomy).length;
  const stopped = p.workflow.nodes.filter((n) => !n.enabled).length;
  const rules = p.settings.phaseRules;
  const items = rules.reduce((n, r) => n + r.acceptance.filter((a) => a.enabled).length, 0);
  return [
    (role && !role.startsWith("#") ? role : body[0]) ?? "未記入",
    policy ? `${policy}項目` : "既定の内容",
    [interval(p, catalog), stopped ? `止めたステップ ${stopped}つ` : "全部のステップが有効"].filter(Boolean).join(" · "),
    `${rules.length}つの段階 · 受け入れ要件 ${items}項目`,
  ];
}

/** これから決める4つ（初期設定）と、今の内容（変更）を横に並べる。動きは、祖先に .is-play がある時だけ付く */
export default function ObFour({ now, catalog, mode, changed, onOpen }: ObFourProps) {
  const summary = mode === "edit" ? fourSummary(now, catalog) : null;
  const edited = new Set(changed.map(cellOf));
  return (
    <div className="ob-center">
      <div className="ob-w760 ob-pos ob-four">
        {FOUR.map(([name, note], i) => (
          <section
            key={name}
            className="settings-section"
            data-k={`f${i}`}
            aria-label={name}
            data-in="in"
            style={{ "--d": `${320 + i * 140}ms` } as CSSProperties}
          >
            <span className="num ob-no">{i + 1}</span>
            <h3>{name}</h3>
            <p className="settings-note">{summary ? summary[i] : note}</p>
            {summary && (
              <span className="settings-status" role="status">
                {edited.has(i) ? (
                  <>
                    変更あり
                    <span className="settings-edited" aria-label="変えた所">
                      ●
                    </span>
                  </>
                ) : (
                  "保存済み"
                )}
              </span>
            )}
            {/* 項目の全体を覆う。押すと、その設定を手で直せる画面が開く */}
            {onOpen && <button type="button" className="ob-four-open" aria-label={`${name}を開く`} onClick={() => onOpen(i)} />}
          </section>
        ))}
      </div>
    </div>
  );
}
