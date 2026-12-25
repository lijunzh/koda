//! A session's goal: the requests that set it, and the turns that go on
//! with it after one ends.

use super::*;

impl SessionTask {
    /// Answer a goal request while no turn runs.
    pub(super) async fn goal_request(
        &mut self,
        request: GoalRequest,
        reply: oneshot::Sender<Answer>,
    ) {
        if !matches!(request, GoalRequest::Get) {
            self.strikes.reset();
            self.held = false;
            self.check = None;
        }
        let set = goal_request(
            &self.session.db,
            &self.session.id,
            &self.sink,
            request,
            reply,
            self.config.max_goal_token_budget,
        )
        .await;
        let Some(set) = set else {
            return;
        };
        if set.starts || set.objective_changed {
            hear_goal(
                self.session.agent.tools.reviews(),
                &self.sink,
                &self.session.db,
                &self.session.id,
                &set.goal.objective,
            )
            .await;
        }
        if set.starts {
            // What the user stopped before it was another goal's, or no
            // goal's.
            self.background().agents().take_user_stopped();
        }
        // A session started with a goal is named by it, as by a first prompt.
        if !self.session.title_set {
            self.session.title_set = true;
            let title: String = set.goal.objective.chars().take(50).collect();
            let _ = self
                .session
                .db
                .set_session_title(&self.session.id, &title)
                .await;
        }
    }

    /// While idle: a turn that tells the model its background work
    /// finished, as Claude Code starts one when a background task does; or,
    /// on a goal it has kept waiting, a check-in on it.
    pub(super) async fn wake(&mut self) -> Option<Next> {
        if !self.peek_command() || self.waiting.is_some() {
            return None;
        }
        if self.background().has_notices() {
            let turn_id = uuid::Uuid::new_v4().to_string();
            return Some(self.run_turn(turn_id, Work::Wake).await);
        }
        self.check_in().await
    }

    /// Check in on background work that has kept the goal waiting past its
    /// check-in time, as Claude Code does: the goal's turn, with the running
    /// commands and agents listed first.
    pub(super) async fn check_in(&mut self) -> Option<Next> {
        if !self.goal_may_run() {
            return None;
        }
        let interval = self.config.goal_checkin?;
        let waited = self.checkin.due(interval)?;
        let goal = self.active_goal().await?;
        let running: Vec<_> = self
            .background()
            .snapshot()
            .into_iter()
            .filter(|process| {
                process.spawner.is_none()
                    && process.status == koda_core::tools::bg_process::BgProcessStatus::Running
            })
            .collect();
        let agents: Vec<_> = self
            .background()
            .agents()
            .snapshot()
            .into_iter()
            .filter(|agent| agent.state == koda_core::tools::bg_agents::AgentState::Running)
            .collect();
        // An agent waiting for the user to approve a call isn't stuck, and
        // the model can't answer for them.
        if running.is_empty() && agents.iter().all(|agent| agent.waiting) {
            self.checkin.wait_anew();
            return None;
        }
        let last = self.checkin.checked_in(interval);
        let message = format!(
            "{}\n\n{}",
            crate::goal::checkin_message(&running, &agents, waited, last),
            self.continuation(&goal)
        );
        self.start_goal_turn(&message).await
    }

    /// Whether Koda may start a turn on the goal by itself now.
    pub(super) fn goal_may_run(&self) -> bool {
        self.config.goals && !self.held && self.session.mode() != koda_core::trust::TrustMode::Plan
    }

    /// Whether the session has a goal that isn't reached yet: active, or
    /// one that can be resumed.
    async fn has_goal_to_reach(&self) -> bool {
        let goal = self.session.db.get_goal(&self.session.id).await;
        // Unread, it may.
        goal.map_or(true, |goal| {
            goal.is_some_and(|goal| goal.status != koda_core::goal::GoalStatus::Complete)
        })
    }

    /// The session's goal, if it is active.
    pub(super) async fn active_goal(&self) -> Option<koda_core::goal::Goal> {
        match self.session.db.get_goal(&self.session.id).await {
            Ok(Some(goal)) if goal.status == koda_core::goal::GoalStatus::Active => Some(goal),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("couldn't read the session's goal: {e:#}");
                None
            }
        }
    }

    /// What starts a turn Koda runs on the goal by itself, by its judge.
    pub(super) fn continuation(&self, goal: &koda_core::goal::Goal) -> String {
        match self.config.judge_of_goals() {
            koda_config::GoalJudge::Model => koda_core::goal::continuation_message(goal),
            koda_config::GoalJudge::Evaluator => {
                koda_core::goal::evaluated_continuation_message(goal, self.check.as_deref())
            }
        }
    }

    /// Save `message`, unseen by clients, and run the goal's turn on it.
    /// It says first what the user stopped, which nothing else tells the
    /// model.
    pub(super) async fn start_goal_turn(&mut self, message: &str) -> Option<Next> {
        let stopped = self.background().agents().take_user_stopped();
        let message = &if stopped.is_empty() {
            message.to_string()
        } else {
            format!("{}\n\n{message}", crate::goal::stopped_message(&stopped))
        };
        // Where the history stands before the message, for `session/revert`.
        let boundary = self.session.db.message_boundary(&self.session.id).await;
        if let Err(e) = self
            .session
            .db
            .insert_message(
                &self.session.id,
                &Role::User,
                Some(message),
                None,
                None,
                None,
            )
            .await
        {
            tracing::warn!("couldn't start a turn on the goal: {e:#}");
            return None;
        }
        let turn_id = uuid::Uuid::new_v4().to_string();
        self.mark_turn_start(&turn_id, boundary.ok()).await;
        Some(self.run_turn(turn_id, Work::Goal).await)
    }

    /// Start a turn on the session's goal, if it is active, nothing waits
    /// and the user didn't just interrupt: Codex's continuation when a
    /// thread goes idle.
    pub(super) async fn continue_goal(&mut self) -> Option<Next> {
        if !self.has_goal_to_reach().await {
            // Nothing waits for what the user stopped.
            self.background().agents().take_user_stopped();
        }
        // A client's command goes first; with the host gone, nothing starts.
        if !self.goal_may_run() || !self.peek_command() || self.waiting.is_some() {
            return None;
        }
        let goal = self.active_goal().await?;
        // Background work still going holds the goal, as Claude Code's waits
        // for it: its end starts a turn, and the goal goes on after it. A
        // check-in catches what hangs.
        if self.background().any_working() {
            self.checkin.wait();
            return None;
        }
        self.checkin.done_waiting();
        let message = self.continuation(&goal);
        self.start_goal_turn(&message).await
    }
}
