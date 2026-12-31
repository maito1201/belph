//! 読み取りの有効期間は本人が許可した一つのファイル・実行・伝言の内側に限る。
//! ACP と MCP の間で照合する番号と指紋はメモリにだけ置く。
use super::{FeedbackState, ReadGrants, RunRegistry};
use crate::{
    file_comparison::{MatchBasis, Sample, TextWitness, compare_basis},
    models::{
        BasisVersion, CompletedFeedback, Executor, FileComparison, ReportBasis, Task, TaskStatus,
    },
};
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceRead {
    instruction_id: i64,
    read_id: String,
    line: u32,
}

pub(crate) enum FeedbackOutcome {
    Reread,
    Recorded(CompletedFeedback),
}

#[derive(Debug)]
pub(super) struct TrackedSample {
    original: Sample,
    latest: Mutex<ReadState>,
}

#[derive(Debug)]
enum ReadState {
    Waiting,
    Ready,
    Pending(Uuid),
    Read(Uuid, TextWitness),
}

impl TrackedSample {
    pub(super) fn new(original: Sample) -> Self {
        Self {
            original,
            latest: Mutex::new(ReadState::Waiting),
        }
    }

    pub(super) fn start(&self) {
        *self.latest.lock().unwrap() = ReadState::Ready;
    }

    fn reference(&self) -> Option<Uuid> {
        match &*self.latest.lock().unwrap() {
            ReadState::Read(id, _) => Some(*id),
            _ => None,
        }
    }

    fn cited(&self, source: &SourceRead) -> Option<(Uuid, TextWitness)> {
        let latest = self.latest.lock().unwrap();
        match &*latest {
            ReadState::Read(id, text) if source.read_id == id.to_string() => {
                Some((*id, text.clone()))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct EvidenceRead {
    sample: Weak<TrackedSample>,
    id: Uuid,
}

impl ReadGrants {
    pub(crate) fn begin_evidence_read(
        &self,
        path: &str,
        grant_id: &str,
        session: &str,
    ) -> Option<EvidenceRead> {
        let entries = self.0.lock().unwrap();
        let entry = entries
            .get(path)
            .filter(|r| r.grant.id == grant_id && r.session == session)?;
        let sample = entry.sample.as_ref()?;
        let mut latest = sample.latest.lock().unwrap();
        if matches!(*latest, ReadState::Waiting) {
            return None;
        }
        // 開始時に前の番号を失効させる。並行した古い完了通知も採用しない。
        let id = Uuid::new_v4();
        *latest = ReadState::Pending(id);
        Some(EvidenceRead {
            sample: Arc::downgrade(sample),
            id,
        })
    }
}

impl EvidenceRead {
    pub(crate) fn finish(&self, text: &str) {
        let Some(sample) = self.sample.upgrade() else {
            return;
        };
        let text = TextWitness::from_read(text);
        let mut latest = sample.latest.lock().unwrap();
        match *latest {
            ReadState::Pending(id) if id == self.id => {
                *latest = text.map_or(ReadState::Ready, |value| ReadState::Read(id, value));
            }
            ReadState::Read(id, _) if id == self.id => *latest = ReadState::Ready,
            _ => {}
        }
    }

    pub(crate) fn invalidate(&self) {
        if let Some(sample) = self.sample.upgrade() {
            let mut latest = sample.latest.lock().unwrap();
            if matches!(*latest, ReadState::Pending(id) | ReadState::Read(id, _) if id == self.id) {
                *latest = ReadState::Ready;
            }
        }
    }
}

impl RunRegistry {
    fn feedback_sample(
        &self,
        task: i64,
        generation: Uuid,
        session: &str,
    ) -> Option<(i64, Arc<TrackedSample>)> {
        let inner = self.inner.lock().unwrap();
        let run = inner.tasks.get(&task)?;
        if run.control.generation() != generation
            || run.control.is_killed()
            || run.control.has_exited()
        {
            return None;
        }
        let (&event, item) = run.feedback.iter().max_by_key(|(id, _)| *id)?;
        let sample = item.edit.as_ref()?.baseline.as_ref()?.sample.upgrade()?;
        (item.session == session).then_some((event, sample))
    }

    pub(crate) fn can_cite(&self, task: i64, generation: Uuid, session: &str, event: i64) -> bool {
        self.feedback_sample(task, generation, session)
            .is_some_and(|(id, _)| id == event)
    }

    pub(crate) fn source_read(&self, task: &Task, generation: Uuid) -> Option<Uuid> {
        if task.status != TaskStatus::Running || task.executor != Executor::Background {
            return None;
        }
        let (_, sample) = self.feedback_sample(task.id, generation, task.session_id.as_deref()?)?;
        sample.reference()
    }

    // 完了の判定と保存で同じ一回の採取結果を使う。送信中の伝言は受領が確定するまで結び付けない。
    pub(crate) fn completed_feedback(
        &self,
        task: &Task,
        event: i64,
        source: Option<(&SourceRead, Uuid)>,
    ) -> Option<FeedbackOutcome> {
        if task.status != TaskStatus::Running || task.executor != Executor::Background {
            return None;
        }
        let (generation, edit, requested) = {
            let inner = self.inner.lock().unwrap();
            let run = inner.tasks.get(&task.id)?;
            let item = run.feedback.get(&event)?;
            if item.state == FeedbackState::Sending
                || task.session_id.as_ref() != Some(&item.session)
            {
                return None;
            }
            (
                run.control.generation(),
                item.edit.clone(),
                item.reread_requested,
            )
        };
        let measured = edit.as_ref().and_then(|e| {
            let before = e.baseline.as_ref()?;
            let sample = before.sample.upgrade()?;
            let cited = source
                .filter(|(s, g)| *g == generation && s.instruction_id == event)
                .and_then(|(s, _)| sample.cited(s).map(|(id, text)| (id, text, s.line)));
            let (same, line, matched) = self.with_comparison_grant(
                task.id,
                generation,
                &e.session,
                &before.path,
                &before.grant_id,
                |resolved| {
                    compare_basis(
                        &sample.original,
                        &before.path,
                        resolved,
                        cited.as_ref().map(|(_, text, row)| (text, *row)),
                    )
                },
            )?;
            let basis = cited.zip(matched).and_then(|((id, _, line), m)| {
                if sample.reference() != Some(id) {
                    return None;
                }
                let version = match m {
                    MatchBasis::Denial => BasisVersion::Denial,
                    MatchBasis::Report => BasisVersion::Report,
                    MatchBasis::Both => BasisVersion::Both,
                    MatchBasis::Neither => BasisVersion::Neither,
                };
                Some(ReportBasis {
                    line,
                    version,
                    rechecked: requested
                        && matches!(version, BasisVersion::Report | BasisVersion::Both),
                })
            });
            Some((same, line, basis))
        });
        if !self.accepts_worker(task.id, generation) {
            return None;
        }
        let (comparison, first_difference, basis) = match measured {
            Some((true, _, b)) => (FileComparison::Same, None, b),
            Some((false, line, b)) => (FileComparison::Changed, line, b),
            None => (FileComparison::Unknown, None, None),
        };
        let unresolved_read = basis.as_ref().map_or(requested, |b| {
            matches!(b.version, BasisVersion::Denial | BasisVersion::Neither)
        });
        if unresolved_read && !requested {
            let mut inner = self.inner.lock().unwrap();
            let run = inner
                .tasks
                .get_mut(&task.id)
                .filter(|r| r.control.generation() == generation)?;
            let item = run.feedback.get_mut(&event)?;
            if let Some(sample) = item.edit.as_ref()?.baseline.as_ref()?.sample.upgrade() {
                sample.start();
                item.reread_requested = true;
                return Some(FeedbackOutcome::Reread);
            }
        }
        Some(FeedbackOutcome::Recorded(CompletedFeedback {
            id: event,
            comparison,
            reviewed: false,
            first_difference,
            basis,
            unresolved_read,
            file_name: edit.map(|e| e.name.clone()),
        }))
    }
}
