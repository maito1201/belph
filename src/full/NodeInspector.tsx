import { FolderOpen, Plus, Trash2, X } from "lucide-react";
import { useRef, useState } from "react";
import type { Catalog, ConfigValue, FieldSpec, Flow, ItemField, KindSpec, Rule, Workflow, WorkflowEdge, WorkflowNode } from "../api/types";
import { CATEGORY_LABEL, flowLabel, inPorts, nameOf, outPorts, str, value, type Specs } from "./workflowGraph";

/** when の条件を満たす欄だけ出す */
const shown = (node: WorkflowNode, spec: KindSpec, f: FieldSpec) => !f.when || f.when.values.includes(str(node, spec, f.when.key));

interface NodeInspectorProps {
  node: WorkflowNode;
  spec: KindSpec;
  draft: Workflow;
  catalog: Catalog;
  /** 入口に流れてくる項目の種類（つながっていなければ null） */
  inflow: Flow | null;
  fromEvent: string | null;
  label(id: string): string;
  lastWorked: { text: string; running: boolean } | null;
  specs: Specs;
  /** ファンクションの中を開く */
  onOpen(): void;
  linkProblem(from: string, port: string, to: string, toPort: string): string | null;
  onPatch(f: (n: WorkflowNode) => WorkflowNode): void;
  onLink(from: string, port: string, to: string, toPort: string): void;
  onUnlink(edge: WorkflowEdge): void;
  onRemove(): void;
}

/** 選んだノードの設定: 名前・有効・部品ごとの欄・出口のつなぎ先・入口 */
export default function NodeInspector({ node, spec, draft, catalog, specs, inflow, fromEvent, label, lastWorked, linkProblem, onPatch, onLink, onUnlink, onRemove, onOpen }: NodeInspectorProps) {
  const ports = outPorts(draft, node, specs);
  const inputs = inPorts(draft, node, specs);
  const level = draft.nodes.filter((n) => (n.parent ?? "") === (node.parent ?? ""));
  const setConfig = (key: string, v: ConfigValue | undefined) =>
    onPatch((n) => {
      const config = { ...n.config };
      if (v === undefined) delete config[key];
      else config[key] = v;
      return { ...n, config };
    });
  const incoming = draft.edges.filter((e) => e.to === node.id);
  const disconnected = inputs.length > 0 && !incoming.length;
  // 接続した直後に入口の表示が画面の下へ飛ばないよう、選択中は同じ位置に保つ。
  const [startedDisconnected] = useState(disconnected);
  const inlet = useRef<HTMLElement>(null);
  const sources = disconnected ? level.flatMap(n => {
    if (!n.enabled || n.id === node.id) return [];
    const outputs = outPorts(draft, n, specs);
    return outputs.flatMap(port => inputs.flatMap(input => {
      if (linkProblem(n.id, port.id, node.id, input.id)) return [];
      const from = label(n.id) + (outputs.length > 1 ? " · " + port.label : "");
      return [{ node: n.id, port: port.id, input: input.id, text: from + (inputs.length > 1 ? " → " + input.label : "") }];
    }));
  }) : [];
  const inletFirst = disconnected || startedDisconnected;
  const entry = inputs.length > 0 && (
    <section ref={inlet} tabIndex={-1} className="wf-sec wf-incoming" aria-label="入口">
      {disconnected ? <>
        <p className="wf-link-issue">
          {node.kind === "function" ? "入口が未接続です。外からの入力は届きません" : "入口が未接続のため、この工程は動きません"}
        </p>
        {sources.length ? (
          <select className="prc-input" aria-label="接続元" value="" onChange={e => {
            const source = sources[e.target.selectedIndex - 1];
            if (!source) return;
            onLink(source.node, source.port, node.id, source.input);
            inlet.current?.focus({ preventScroll: true });
          }}>
            <option value="">接続元を選ぶ…</option>
            {sources.map((s, i) => <option key={i} value={i}>
              {s.text}{sources.some(other => other !== s && other.text === s.text) && `（${s.node}・${s.port}）`}
            </option>)}
          </select>
        ) : <p className="settings-note">同じ階層に接続できる有効な出口がありません</p>}
      </> : <>
        <h3>{inletFirst ? "接続元" : "入口"}{!inletFirst && inflow && <span className="wf-flow">{flowLabel(inflow)}が流れてくる</span>}</h3>
        <ul className="wf-links">
          {incoming.map(e => {
            const source = level.find(n => n.id === e.from);
            const outputs = source ? outPorts(draft, source, specs) : [];
            return <li key={`${e.from}:${e.port}:${e.toPort}`}>
              ← {label(e.from)}{outputs.length > 1 && " · " + (outputs.find(p => p.id === e.port)?.label ?? e.port)}
              {inputs.length > 1 && `（${inputs.find(x => x.id === e.toPort)?.label ?? e.toPort}へ）`}
            </li>;
          })}
        </ul>
      </>}
    </section>
  );
  /** つなぐ先の名前。入口が2つ以上あるノードはどの入口かも出す */
  const target = (id: string, toPort: string) => {
    const n = draft.nodes.find((x) => x.id === id);
    const ins = n ? inPorts(draft, n, specs) : [];
    return ins.length > 1 ? `${label(id)}の「${ins.find((x) => x.id === toPort)?.label ?? toPort}」` : label(id);
  };

  return (
    <div className="wf-insp">
      <div className="wf-insp-head">
        <h2>{nameOf(node, spec)}</h2>
        <button
          type="button"
          role="switch"
          aria-checked={node.enabled}
          aria-label="有効"
          className="switch"
          onClick={() => onPatch((n) => ({ ...n, enabled: !n.enabled }))}
        >
          <span className="switch-track" aria-hidden="true">
            <span className="switch-knob" />
          </span>
          有効
        </button>
      </div>
      <p className="wf-insp-kind">
        <span className={`wf-chip c-${spec.category}`}>{CATEGORY_LABEL[spec.category]}</span>
        {spec.label !== CATEGORY_LABEL[spec.category] && <span className="wf-kind">{spec.label}</span>}
      </p>
      <p className="settings-note">{spec.summary}</p>
      {lastWorked && <p className="settings-note wf-last-run num">{!lastWorked.running && "最終実行 "}{lastWorked.text}</p>}
      {inletFirst && entry}
      {node.kind === "function" && (
        <button type="button" className="btn btn-s wf-open" onClick={onOpen}>
          <FolderOpen width={14} height={14} aria-hidden="true" />
          中を開く
        </button>
      )}

      <section className="wf-sec" aria-label="設定">
        <h3>設定</h3>
        <label className="wf-field wf-field-col">
          <span>名前</span>
          <input className="prc-input" value={node.title} placeholder={spec.label} onChange={(e) => onPatch((n) => ({ ...n, title: e.target.value }))} />
        </label>
        {spec.fields
          .filter((f) => shown(node, spec, f))
          .map((f) => (
            <ConfigField
              key={f.key}
              field={f}
              value={value(node, f)}
              catalog={catalog}
              // 遂行の条件は順番が来た時のチケットで確かめるので、チケットの項目と全体の値だけを選ばせる
              inflow={node.kind === "gate" ? "tasks" : inflow}
              fromEvent={node.kind === "gate" ? null : fromEvent}
              onChange={(v) => setConfig(f.key, v)}
            />
          ))}
      </section>

      {node.kind === "function" && ports.length + inputs.length === 0 && (
        <p className="settings-note">中に「入口」「出口」を置くと、このファンクションをほかのノードとつなげます。</p>
      )}
      {ports.length > 0 && (
        <section className="wf-sec" aria-label="出口">
          <h3>出口</h3>
          {ports.map((p) => {
            const out = draft.edges.filter((e) => e.from === node.id && e.port === p.id);
            const candidates = level.flatMap((n) => inPorts(draft, n, specs).map((i) => ({ n, toPort: i.id }))).filter(({ n, toPort }) => !linkProblem(node.id, p.id, n.id, toPort));
            return (
              <div key={p.id} className="wf-port-row">
                <p className="wf-port-name">{p.label}</p>
                <ul className="wf-links">
                  {out.map((e) => (
                    <li key={`${e.to}:${e.toPort}`}>
                      → {target(e.to, e.toPort)}
                      <button type="button" className="icon-btn" aria-label={`${p.label} → ${target(e.to, e.toPort)} を外す`} onClick={() => onUnlink(e)}>
                        <X aria-hidden="true" />
                      </button>
                    </li>
                  ))}
                </ul>
                {candidates.length > 0 && (
                  <select
                    className="prc-input"
                    aria-label={`${p.label}のつなぐ先`}
                    value=""
                    onChange={(e) => {
                      const [to, toPort] = e.target.value.split("|");
                      if (to) onLink(node.id, p.id, to, toPort);
                    }}
                  >
                    <option value="">つなぐ先を足す…</option>
                    {candidates.map(({ n, toPort }) => (
                      <option key={`${n.id}|${toPort}`} value={`${n.id}|${toPort}`}>
                        {target(n.id, toPort)}（{n.id}）
                      </option>
                    ))}
                  </select>
                )}
              </div>
            );
          })}
        </section>
      )}

      {!inletFirst && entry}

      <div className="wf-sec">
        <button type="button" className="btn btn-ghost btn-s wf-remove" onClick={onRemove}>
          <Trash2 width={14} height={14} aria-hidden="true" />
          {node.kind === "function" ? "ファンクションを中ごと消す" : "ノードを消す"}
        </button>
      </div>
    </div>
  );
}

interface ConfigFieldProps {
  field: FieldSpec;
  value: ConfigValue | undefined;
  catalog: Catalog;
  inflow: Flow | null;
  fromEvent: string | null;
  onChange(v: ConfigValue | undefined): void;
}

/** 設定の欄1つ。種類（数値・オンオフ・選ぶ・複数選ぶ・文・ルール）で出し分ける */
function ConfigField({ field: f, value: v, catalog, inflow, fromEvent, onChange }: ConfigFieldProps) {
  const note = f.note && <span className="settings-note wf-field-note">{f.note}</span>;
  switch (f.kind.type) {
    case "number":
      return (
        <>
          <label className="wf-field">
            <span>{f.label}</span>
            <span className="wf-num">
              <NumberInput min={f.kind.min} max={f.kind.max} value={v as number} onChange={onChange} />
              {f.kind.unit}
            </span>
          </label>
          {note}
        </>
      );
    case "bool":
      return (
        <label className="wf-check">
          <input type="checkbox" checked={v as boolean} onChange={(e) => onChange(e.target.checked)} />
          {f.label}
        </label>
      );
    case "select":
      return (
        <label className="wf-field">
          <span>{f.label}</span>
          <select className="prc-input" value={v as string} onChange={(e) => onChange(e.target.value)}>
            {f.kind.options.map(([o, l]) => (
              <option key={o} value={o}>
                {l}
              </option>
            ))}
          </select>
        </label>
      );
    case "choices": {
      const picked = v as string[];
      return (
        <fieldset className="wf-choices">
          <legend>{f.label}</legend>
          {f.kind.options.map(([o, l]) => (
            <label key={o} className="wf-check">
              <input type="checkbox" checked={picked.includes(o)} onChange={(e) => onChange(e.target.checked ? [...picked, o] : picked.filter((x) => x !== o))} />
              {l}
            </label>
          ))}
        </fieldset>
      );
    }
    case "text":
      return (
        <div className="wf-field-col">
          <label className="wf-field wf-field-col">
            <span>{f.label}</span>
            {f.kind.multiline ? (
              <textarea className="prc-input wf-text" rows={6} value={v as string} onChange={(e) => onChange(e.target.value)} />
            ) : (
              <input className="prc-input" value={v as string} onChange={(e) => onChange(e.target.value)} />
            )}
          </label>
          {note}
        </div>
      );
    case "rules":
      return (
        <>
          <RulesEditor label={f.label} rules={v as Rule[]} catalog={catalog} inflow={inflow} fromEvent={fromEvent} onChange={onChange} />
          {note}
        </>
      );
  }
}

/** 比べ方の既定の値（項目の型ごと） */
function defaultValue(f: ItemField): Rule["value"] {
  if (f.value.type === "number") return 0;
  if (f.value.type === "text") return "";
  if (f.value.type === "select") return [];
  return null;
}

interface RulesEditorProps {
  label: string;
  rules: Rule[];
  catalog: Catalog;
  inflow: Flow | null;
  fromEvent: string | null;
  onChange(rules: Rule[]): void;
}

/** 条件のルール。項目・比べ方・値をプルダウンで選ぶ。項目は入口に流れてくるものに合うものだけ出す */
function RulesEditor({ label, rules, catalog, inflow, fromEvent, onChange }: RulesEditorProps) {
  // チケットの項目は GitHub の変化にも使える（その変化を扱うチケットの値）
  const fits = (f: ItemField) => f.flow === null || inflow === null || f.flow === inflow || (f.flow === "tasks" && inflow === "changes");
  const fields = catalog.fields.filter((f) => fits(f) && (!f.event || f.event === fromEvent || inflow === null));
  const shown = (f: ItemField) => (inflow === "changes" && f.flow === "tasks" ? `扱うチケットの${f.label}` : f.label);
  const opsOf = (f: ItemField) => catalog.ops.filter(([, , t]) => t === f.value.type);
  const set = (i: number, r: Rule) => onChange(rules.map((x, j) => (j === i ? r : x)));
  const fresh = (f: ItemField): Rule => ({ field: f.key, op: opsOf(f)[0][0], value: defaultValue(f) });

  return (
    <fieldset className="wf-rules">
      <legend>{label}</legend>
      {rules.map((r, i) => {
        const f = catalog.fields.find((x) => x.key === r.field);
        return (
          <div key={i} className="wf-rule">
            <select className="prc-input" aria-label={`ルール${i + 1}の項目`} value={r.field} onChange={(e) => set(i, fresh(catalog.fields.find((x) => x.key === e.target.value)!))}>
              {!fields.some((x) => x.key === r.field) && <option value={r.field}>{f?.label ?? r.field}（ここでは使えない）</option>}
              {fields.map((x) => (
                <option key={x.key} value={x.key}>
                  {shown(x)}
                </option>
              ))}
            </select>
            {f && (
              <div className="wf-rule-row">
                <RuleValue field={f} rule={r} index={i} onChange={(value) => set(i, { ...r, value })} />
                <select className="prc-input wf-rule-op" aria-label={`ルール${i + 1}の比べ方`} value={r.op} onChange={(e) => set(i, { ...r, op: e.target.value })}>
                  {opsOf(f).map(([o, l]) => (
                    <option key={o} value={o}>
                      {l}
                    </option>
                  ))}
                </select>
                <button type="button" className="icon-btn" aria-label={`ルール${i + 1}を消す`} onClick={() => onChange(rules.filter((_, j) => j !== i))}>
                  <X aria-hidden="true" />
                </button>
              </div>
            )}
          </div>
        );
      })}
      <button type="button" className="btn btn-ghost btn-s" disabled={!fields.length} onClick={() => onChange([...rules, fresh(fields[0])])}>
        <Plus width={14} height={14} aria-hidden="true" />
        ルールを足す
      </button>
    </fieldset>
  );
}

function RuleValue({ field: f, rule: r, index, onChange }: { field: ItemField; rule: Rule; index: number; onChange(v: Rule["value"]): void }) {
  const name = `ルール${index + 1}の値`;
  switch (f.value.type) {
    case "bool":
      return null;
    case "number":
      return (
        <span className="wf-num">
          <NumberInput key={r.field} min={-100000} max={100000} label={name} value={typeof r.value === "number" ? r.value : 0} onChange={(n) => onChange(n ?? 0)} />
          {f.value.unit}
        </span>
      );
    case "text":
      return <input className="prc-input" aria-label={name} value={typeof r.value === "string" ? r.value : ""} onChange={(e) => onChange(e.target.value)} />;
    case "select": {
      const picked = Array.isArray(r.value) ? r.value : [];
      return (
        <span className="wf-rule-pick" role="group" aria-label={name}>
          {f.value.options.map(([o, l]) => (
            <label key={o} className="wf-check">
              <input type="checkbox" checked={picked.includes(o)} onChange={(e) => onChange(e.target.checked ? [...picked, o] : picked.filter((x) => x !== o))} />
              {l}
            </label>
          ))}
        </span>
      );
    }
  }
}

/** 数値の欄。打っている途中の文字は欄が持ち、数値として読めた時だけ設定に入れる（空なら既定） */
function NumberInput({ min, max, value, label, onChange }: { min: number; max: number; value: number; label?: string; onChange(n: number | undefined): void }) {
  const [text, setText] = useState(String(value));
  return (
    <input
      type="number"
      className="prc-input"
      aria-label={label}
      min={min}
      max={max}
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        const n = Number(e.target.value);
        onChange(e.target.value.trim() === "" ? undefined : Number.isFinite(n) ? n : value);
      }}
      onBlur={() => setText(String(value))}
    />
  );
}
