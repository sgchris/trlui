//! A worktree list the tests control.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, AppContext as _, Entity, Subscription, TestAppContext};

use super::worktrees::{KnownWorktree, WorktreeSource};

pub fn worktree(project: &str, name: &str, path: &str) -> KnownWorktree {
    KnownWorktree {
        path: path.into(),
        project: project.to_string().into(),
        name: name.to_string().into(),
        tilde: path.to_string().into(),
        missing: false,
    }
}

#[derive(Default)]
struct Listed {
    worktrees: Vec<KnownWorktree>,
    current: Option<PathBuf>,
}

#[derive(Clone)]
pub struct FakeSource {
    listed: Rc<RefCell<Listed>>,
    signal: Entity<()>,
}

impl FakeSource {
    pub fn new(
        worktrees: Vec<KnownWorktree>,
        current: Option<&str>,
        cx: &mut TestAppContext,
    ) -> Self {
        let listed = Listed {
            worktrees,
            current: current.map(Into::into),
        };
        Self {
            listed: Rc::new(RefCell::new(listed)),
            signal: cx.update(|cx| cx.new(|_| ())),
        }
    }

    /// Change the list and tell whoever watches it.
    pub fn change(&self, cx: &mut TestAppContext, change: impl FnOnce(&mut Vec<KnownWorktree>)) {
        change(&mut self.listed.borrow_mut().worktrees);
        self.signal.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    pub fn set_current(&self, cx: &mut TestAppContext, path: &str) {
        self.listed.borrow_mut().current = Some(Path::new(path).into());
        self.signal.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
}

impl WorktreeSource for FakeSource {
    fn worktrees(&self, _: &App) -> Vec<KnownWorktree> {
        self.listed.borrow().worktrees.clone()
    }

    fn current(&self, _: &App) -> Option<PathBuf> {
        self.listed.borrow().current.clone()
    }

    fn observe(&self, on_change: Box<dyn Fn(&mut App)>, cx: &mut App) -> Subscription {
        cx.observe(&self.signal, move |_, cx| on_change(cx))
    }
}
