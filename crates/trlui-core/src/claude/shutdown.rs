//! Stop escalation: interrupt -> EOF -> SIGTERM -> SIGKILL (Spec §11.1).

use std::time::Duration;

use super::process::{Inner, wait_until};
use super::{ExitIntent, StopBudgets};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopStage {
    /// The process was already gone.
    AlreadyExited,
    /// Exited after the interrupt and/or stdin EOF.
    Graceful,
    /// Needed SIGTERM to the process group.
    Terminated,
    /// Needed SIGKILL (or `Child::kill` on Windows).
    Killed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopOutcome {
    /// A turn was running when the stop began.
    pub had_turn: bool,
    /// That turn ended with a `result` within the interrupt budget.
    pub turn_ended_with_result: bool,
    pub stage: StopStage,
}

#[cfg(unix)]
fn signal_group(inner: &Inner, sig: nix::sys::signal::Signal) {
    if let Some(pid) = inner.pid {
        // The child leads its own group (`process_group(0)`), so pgid == pid.
        // ESRCH (nothing left in the group) is expected and ignored.
        let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid as i32), sig);
    }
}

/// Immediately kill the process (and its group on Unix).
pub(crate) fn hard_kill(inner: &Inner) {
    #[cfg(unix)]
    signal_group(inner, nix::sys::signal::Signal::SIGKILL);
    inner.request_kill();
}

pub(crate) async fn stop(inner: &Inner, budgets: StopBudgets) -> StopOutcome {
    inner.set_intent(ExitIntent::Stop);
    if inner.has_exited() {
        return StopOutcome {
            had_turn: false,
            turn_ended_with_result: false,
            stage: StopStage::AlreadyExited,
        };
    }

    // 1. Interrupt a running turn (denying pending prompts first).
    let had_turn = inner.turn_running();
    let mut turn_ended_with_result = false;
    if had_turn {
        inner.deny_pending();
        if inner.send_interrupt().is_ok() {
            turn_ended_with_result =
                wait_until(budgets.interrupt, || !inner.turn_running() || inner.has_exited())
                    .await
                    && !inner.has_exited();
        }
    }

    // 2. Close stdin and wait for a clean exit.
    inner.close_stdin();
    if wait_until(budgets.eof, || inner.has_exited()).await {
        return StopOutcome {
            had_turn,
            turn_ended_with_result,
            stage: StopStage::Graceful,
        };
    }

    // 3. Escalate.
    #[cfg(unix)]
    {
        use nix::sys::signal::Signal;
        signal_group(inner, Signal::SIGTERM);
        let leader_gone = wait_until(budgets.sigterm, || inner.has_exited()).await;
        // Sweep the group even if the leader died: tool subprocesses may have
        // ignored SIGTERM. Only reached on the escalation path.
        signal_group(inner, Signal::SIGKILL);
        inner.request_kill();
        let stage = if leader_gone {
            StopStage::Terminated
        } else {
            wait_until(Duration::from_secs(2), || inner.has_exited()).await;
            StopStage::Killed
        };
        StopOutcome {
            had_turn,
            turn_ended_with_result,
            stage,
        }
    }
    #[cfg(not(unix))]
    {
        inner.request_kill();
        wait_until(budgets.sigterm.max(Duration::from_secs(1)), || inner.has_exited()).await;
        StopOutcome {
            had_turn,
            turn_ended_with_result,
            stage: StopStage::Killed,
        }
    }
}
