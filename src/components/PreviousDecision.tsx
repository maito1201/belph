import type { ApprovalPresentation } from "../lib/approval";
import "./previousDecision.css";

/** 表示している申請と、以前の申告・本人の指示を混ぜない。 */
export default function PreviousDecision({ data }: { data: ApprovalPresentation }) {
  const last = data.previous;
  if (!last) return null;
  const { feedback, plannedReason, summary } = last;
  const brief = feedback && [...feedback].length <= 60 && !/[\r\n]/u.test(feedback);
  const message = feedback && <blockquote dir="auto">{feedback}</blockquote>;
  return <div className="previous-decision">
    <span>{summary}</span>
    {brief && message}
    {((feedback && !brief) || plannedReason) && <details>
      <summary>{feedback && !brief ? plannedReason ? "前回の指示と申告" : "前回の指示" : "前回の申告"}</summary>
      {feedback && !brief && <><span>却下時の指示</span>{message}</>}
      {plannedReason && <><span>実行役</span><blockquote dir="auto">{plannedReason}</blockquote></>}
    </details>}
  </div>;
}
