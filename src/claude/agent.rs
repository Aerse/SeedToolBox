//! The agents a tab can run: how each is started, how it picks a conversation up
//! again, and what is known about what it is doing.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Agent {
    Claude,
    Codex,
    Pi,
    Dsh,
}

impl Agent {
    pub const ALL: [Agent; 4] = [Agent::Claude, Agent::Codex, Agent::Pi, Agent::Dsh];

    /// Older settings say nothing, which means Claude; an unknown name is None.
    pub fn parse(stored: &str) -> Option<Agent> {
        match stored {
            "" => Some(Agent::Claude),
            _ => Agent::ALL.into_iter().find(|a| a.id() == stored),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Pi => "pi",
            Agent::Dsh => "dsh",
        }
    }

    /// How it is written in the settings; Claude is left out, as before.
    pub fn stored(self) -> String {
        match self {
            Agent::Claude => String::new(),
            _ => self.id().into(),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Codex => "Codex",
            Agent::Pi => "Pi",
            Agent::Dsh => "DSH",
        }
    }

    /// What starts it when the settings give nothing else.
    pub fn command(self) -> &'static str {
        match self {
            // The terminal profiles of DeepSeek Harness are the user's own.
            Agent::Dsh => "dsh web",
            _ => self.id(),
        }
    }

    /// Whether the id of a conversation can be chosen here when it is started.
    pub fn names_sessions(self) -> bool {
        matches!(self, Agent::Claude | Agent::Pi)
    }

    /// What closing a running one means for its conversation.
    pub fn on_close(self) -> &'static str {
        match self {
            Agent::Claude => "对话记录还在，可以用 /resume 找回。",
            Agent::Codex => "可以用 codex resume 手动找回对话。",
            Agent::Pi => "可以用 pi --resume 手动找回对话。",
            Agent::Dsh => "工作台不能替它恢复对话。",
        }
    }

    /// The line to run. `reopened` is a tab that ran before, and `resume` says its
    /// conversation is to be continued.
    pub fn line(
        self,
        command: &str,
        session: Option<&str>,
        reopened: bool,
        resume: bool,
    ) -> String {
        match (self, session) {
            (Agent::Claude, Some(id)) if resume => format!("{command} --resume {id}"),
            // Pi creates the conversation if there is none with this id.
            (Agent::Claude | Agent::Pi, Some(id)) => format!("{command} --session-id {id}"),
            // Which conversation was this tab's is not known, so the user picks.
            (Agent::Codex, _) if reopened && resume => format!("{command} resume"),
            _ => command.to_string(),
        }
    }
}

/// What a tab is doing, as far as something reliable says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Starting,
    Running,
    /// Blocked until the user answers.
    Waiting,
    Idle,
    Exited,
    Failed,
    Unknown,
}

impl State {
    /// `reported` is the status Claude Code gives for its own process. Silence on the
    /// screen says nothing, so without a report the state stays unknown.
    pub fn of(pending: bool, exited: bool, started: bool, reported: Option<&str>) -> State {
        match reported {
            _ if pending => State::Starting,
            _ if !started => State::Failed,
            _ if exited => State::Exited,
            Some("busy") => State::Running,
            Some("waiting") => State::Waiting,
            Some("idle") => State::Idle,
            _ => State::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            State::Starting => "启动中",
            State::Running => "运行中",
            State::Waiting => "等待你处理",
            State::Idle => "空闲",
            State::Exited => "已退出",
            State::Failed => "启动失败",
            State::Unknown => "状态未知",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_run_for_each_agent() {
        let line = |a: Agent, id, reopened, resume| a.line(a.command(), id, reopened, resume);
        let id = Some("i-1");
        assert_eq!(
            line(Agent::Claude, id, false, false),
            "claude --session-id i-1"
        );
        assert_eq!(line(Agent::Claude, id, true, true), "claude --resume i-1");
        assert_eq!(line(Agent::Pi, id, false, true), "pi --session-id i-1");
        assert_eq!(line(Agent::Pi, id, true, true), "pi --session-id i-1");
        assert_eq!(line(Agent::Codex, None, false, true), "codex");
        assert_eq!(line(Agent::Codex, None, true, true), "codex resume");
        assert_eq!(line(Agent::Codex, None, true, false), "codex");
        assert_eq!(line(Agent::Dsh, None, true, true), "dsh web");
    }

    #[test]
    fn old_settings_mean_claude_and_unknown_names_nothing() {
        assert_eq!(Agent::parse(""), Some(Agent::Claude));
        assert_eq!(Agent::parse("claude"), Some(Agent::Claude));
        assert_eq!(Agent::parse("gemini"), None);
        for agent in Agent::ALL {
            assert_eq!(Agent::parse(&agent.stored()), Some(agent));
        }
    }

    #[test]
    fn silence_alone_says_nothing() {
        assert_eq!(State::of(true, false, false, None), State::Starting);
        assert_eq!(State::of(false, false, false, None), State::Failed);
        assert_eq!(State::of(false, true, true, Some("busy")), State::Exited);
        assert_eq!(State::of(false, false, true, None), State::Unknown);
        assert_eq!(State::of(false, false, true, Some("shell")), State::Unknown);
        assert_eq!(
            State::of(false, false, true, Some("waiting")),
            State::Waiting
        );
        assert_eq!(State::of(false, false, true, Some("idle")), State::Idle);
    }
}
