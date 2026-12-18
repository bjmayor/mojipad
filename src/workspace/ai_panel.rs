//! The AI panel: Mojipad's own chat and, next to it, Claude Code and Codex
//! running in a terminal inside the panel. The panel's header switches
//! between them, so an agent is one click away instead of three.

use std::path::PathBuf;

use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use mojipad_core::servers::which;

use super::Workspace;
use super::terminal::{Agent, TerminalView};
use crate::i18n::tr;

/// A Claude Code or Codex session shown in the AI panel.
pub(super) struct HostedAgent {
    /// The project folder it runs in.
    pub root: Option<PathBuf>,
    pub agent: Agent,
    pub view: Entity<TerminalView>,
    _sub: Subscription,
}

/// What the AI panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AiMode {
    Claude,
    Codex,
    DeepSeek,
    /// Mojipad's own chat.
    Chat,
}

impl AiMode {
    /// The order of the header's switch.
    pub(super) const ALL: [AiMode; 4] = [AiMode::Claude, AiMode::Codex, AiMode::DeepSeek, AiMode::Chat];

    /// The name kept in `settings.json`.
    pub(super) fn id(self) -> &'static str {
        match self {
            AiMode::Claude => "claude",
            AiMode::Codex => "codex",
            AiMode::DeepSeek => "deepseek",
            AiMode::Chat => "chat",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<AiMode> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }

    /// The program that runs in the panel, none for the built-in chat.
    pub(super) fn agent(self) -> Option<Agent> {
        match self {
            AiMode::Claude => Some(Agent::Claude),
            AiMode::Codex => Some(Agent::Codex),
            // No terminal version: DeepSeek Harness is only drawn as a chat here.
            AiMode::DeepSeek | AiMode::Chat => None,
        }
    }
}

/// The mode a project opens in: the one chosen last; before anything was
/// chosen, the first agent that is installed; else the built-in chat.
pub(super) fn default_mode(saved: &str, claude_installed: bool, codex_installed: bool) -> AiMode {
    AiMode::from_id(saved).unwrap_or(if claude_installed {
        AiMode::Claude
    } else if codex_installed {
        AiMode::Codex
    } else {
        AiMode::Chat
    })
}

impl AiMode {
    fn label(self) -> &'static str {
        match self {
            AiMode::Claude => "Claude Code",
            AiMode::Codex => "Codex",
            AiMode::DeepSeek => "DeepSeek",
            AiMode::Chat => "Mojipad AI",
        }
    }
}

impl Workspace {
    /// What the panel shows in this project: its own choice, else the last one made anywhere.
    pub(super) fn ai_mode(&self) -> AiMode {
        self.chat.mode.or_else(|| AiMode::from_id(&self.settings.ai_mode)).unwrap_or(AiMode::Chat)
    }

    /// The agent the panel draws as a chat now, when it is one (not a terminal, not Mojipad's own chat).
    pub(super) fn native_kind(&self) -> Option<super::agent_chat::Kind> {
        use super::agent_chat::Kind;
        match self.ai_mode() {
            AiMode::Claude if self.agent_native(Agent::Claude) => Some(Kind::Claude),
            AiMode::Codex if self.agent_native(Agent::Codex) => Some(Kind::Codex),
            AiMode::DeepSeek => Some(Kind::DeepSeek),
            _ => None,
        }
    }

    /// The running session of `agent` in this project.
    pub(super) fn ai_agent_view(&self, agent: Agent) -> Option<&Entity<TerminalView>> {
        let root = self.sidebar.root.as_ref();
        self.ai_agents.iter().find(|a| a.agent == agent && a.root.as_ref() == root).map(|a| &a.view)
    }

    /// Make sure `agent` runs in this project: reuse its session, or start one
    /// (`fresh`: replace it, and don't resume the last conversation).
    pub(super) fn ensure_ai_agent(&mut self, agent: Agent, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_native(agent) {
            self.ensure_native(fresh, window, cx);
            return;
        }
        if !fresh && self.ai_agent_view(agent).is_some() {
            return;
        }
        let root = self.sidebar.root.clone();
        self.ai_agents.retain(|a| !(a.agent == agent && a.root == root));
        let resume = self.resume_agent() && !fresh;
        let Some((session, name, full_access)) = self.spawn_session(None, Some((agent, resume)), window, cx) else { return };
        let (view, sub) = self.hosted_terminal(session, name, full_access, window, cx);
        self.ai_agents.push(HostedAgent { root, agent, view, _sub: sub });
        cx.notify();
    }

    /// Open the panel on `mode` without asking for the focus (it opened by itself).
    fn show_ai_panel(&mut self, mode: AiMode, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.mode = Some(mode);
        self.chat.open = true;
        if let Some(agent) = mode.agent() {
            self.ensure_ai_agent(agent, false, window, cx);
        } else if mode == AiMode::DeepSeek {
            self.ensure_native(false, window, cx);
        }
        cx.notify();
    }

    /// The user picked `mode` in the header: remember it for the next project too.
    pub(super) fn set_ai_mode(&mut self, mode: AiMode, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.ai_mode = mode.id().to_string();
        self.show_ai_panel(mode, window, cx);
        self.focus_ai(window, cx);
    }

    /// Whether `agent` is drawn as a chat in the panel (or run in a terminal).
    pub(super) fn agent_native(&self, agent: Agent) -> bool {
        let id = match agent {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        };
        self.settings.ai_native && !self.settings.ai_terminal.iter().any(|a| a == id)
    }

    /// Draw `agent`'s conversation in the panel, or run it in a terminal: for this agent only.
    pub(super) fn set_agent_native(&mut self, agent: Agent, native: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = match agent {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
        .to_string();
        self.settings.ai_terminal.retain(|a| *a != id);
        if native {
            self.settings.ai_native = true;
        } else {
            self.settings.ai_terminal.push(id);
        }
        self.ensure_ai_agent(agent, false, window, cx);
        self.focus_ai(window, cx);
        cx.notify();
    }

    /// End the agent's session and start a new one that doesn't resume.
    pub(super) fn restart_ai_agent(&mut self, agent: Agent, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_ai_agent(agent, true, window, cx);
        self.focus_ai(window, cx);
    }

    /// Focus what the panel shows: the agent's terminal, or the chat's input.
    pub(super) fn focus_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.native_kind().is_some() {
            return self.focus_native_input(window, cx);
        }
        let handle = match self.ai_mode().agent() {
            Some(agent) => self.ai_agent_view(agent).map(|v| v.focus_handle(cx)),
            None => Some(self.chat.input.focus_handle(cx)),
        };
        if let Some(handle) = handle {
            window.focus(&handle, cx);
        }
    }

    /// Whether the panel has the keyboard.
    pub(super) fn ai_focused(&self, window: &Window, cx: &App) -> bool {
        if self.native_kind().is_some() {
            return self.native_input_focused(window, cx);
        }
        match self.ai_mode().agent() {
            Some(agent) => self.ai_agent_view(agent).is_some_and(|v| v.focus_handle(cx).is_focused(window)),
            None => self.chat.input.focus_handle(cx).is_focused(window),
        }
    }

    /// A project opened: show the AI panel by itself, once per project, with
    /// what was used last. Not for a lone file: Mojipad stays a light editor.
    pub(super) fn ai_panel_on_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.ai_panel_default_open || self.sidebar.root.is_none() || self.chat.auto_shown {
            return;
        }
        self.chat.auto_shown = true;
        if let Some(mode) = AiMode::from_id(&self.settings.ai_mode) {
            self.show_ai_panel(mode, window, cx);
            return;
        }
        // Nothing chosen yet: use the first agent that is installed. The first
        // lookup asks the login shell for its PATH, so it is not done here.
        let root = self.sidebar.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (claude, codex) = cx.background_executor().spawn(async { (which("claude").is_some(), which("codex").is_some()) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // The user may have picked something, or left the project, meanwhile.
                if this.sidebar.root == root && this.chat.mode.is_none() {
                    this.show_ai_panel(default_mode("", claude, codex), window, cx);
                }
            });
        })
        .detach();
    }

    /// The switch in the panel's header.
    pub(super) fn render_ai_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.ai_mode();
        h_flex().gap_0p5().children(AiMode::ALL.into_iter().enumerate().map(|(i, mode)| {
            Button::new(("ai-mode", i))
                .xsmall()
                .ghost()
                .selected(mode == current)
                .label(mode.label())
                .on_click(cx.listener(move |this, _, window, cx| this.set_ai_mode(mode, window, cx)))
        }))
    }

    /// The panel while an agent is selected: the switch, and the agent's terminal.
    pub(super) fn render_ai_agent(&self, agent: Agent, cx: &mut Context<Self>) -> AnyElement {
        if self.agent_native(agent) {
            return self.render_native_chat(cx);
        }
        let theme = cx.theme().clone();
        let header = h_flex()
            .h(px(34.))
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().child(self.render_ai_switch(cx)))
            .child(
                Button::new("ai-chat")
                    .ghost()
                    .xsmall()
                    .label(tr("聊天界面", "Chat view"))
                    .tooltip(tr("改回聊天界面（不是终端）", "Go back to the chat view (not a terminal)"))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_agent_native(agent, true, window, cx))),
            )
            .child(
                Button::new("ai-restart")
                    .ghost()
                    .xsmall()
                    .label(tr("重新开始", "Restart"))
                    .tooltip(tr("结束这个会话，开一个新的（不续聊）", "End this session and start a new one (without resuming)"))
                    .on_click(cx.listener(move |this, _, window, cx| this.restart_ai_agent(agent, window, cx))),
            )
            .child(Button::new("ai-close").ghost().xsmall().icon(IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                this.chat.open = false;
                cx.notify();
            })));
        let body = match self.ai_agent_view(agent) {
            Some(view) => div().flex_1().min_h_0().child(view.clone()).into_any_element(),
            None => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(div().text_sm().text_color(theme.muted_foreground).child(format!("{} {}", agent.name(), tr("没有在运行。", "is not running."))))
                .child(
                    Button::new("ai-start")
                        .small()
                        .primary()
                        .label(tr("启动", "Start"))
                        .on_click(cx.listener(move |this, _, window, cx| this.restart_ai_agent(agent, window, cx))),
                )
                .into_any_element(),
        };
        v_flex().size_full().bg(theme.sidebar).border_l_1().border_color(theme.border).child(header).child(body).into_any_element()
    }

    // Test helpers.

    pub fn ai_panel_open(&self) -> bool {
        self.chat.open
    }

    pub fn ai_panel_mode(&self) -> &'static str {
        self.ai_mode().id()
    }

    pub fn ai_panel_agent_count(&self) -> usize {
        self.ai_agents.len()
    }

    pub fn restart_ai_panel_agent(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = AiMode::from_id(id).and_then(AiMode::agent) {
            self.restart_ai_agent(agent, window, cx);
        }
    }

    pub fn set_ai_panel_mode(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mode) = AiMode::from_id(id) {
            self.set_ai_mode(mode, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AiMode, default_mode};

    #[test]
    fn mode_names_round_trip() {
        for mode in AiMode::ALL {
            assert_eq!(AiMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(AiMode::from_id(""), None);
        assert_eq!(AiMode::from_id("gemini"), None);
    }

    #[test]
    fn only_the_agents_run_a_program() {
        assert!(AiMode::Claude.agent().is_some());
        assert!(AiMode::Codex.agent().is_some());
        assert!(AiMode::Chat.agent().is_none());
    }

    #[test]
    fn the_last_choice_wins_even_if_that_agent_is_not_found() {
        assert_eq!(default_mode("codex", true, false), AiMode::Codex);
        assert_eq!(default_mode("chat", true, true), AiMode::Chat);
    }

    #[test]
    fn before_a_choice_the_first_installed_agent_opens() {
        assert_eq!(default_mode("", true, true), AiMode::Claude);
        assert_eq!(default_mode("", false, true), AiMode::Codex);
        assert_eq!(default_mode("", false, false), AiMode::Chat);
        // A name from a newer Mojipad is not a choice.
        assert_eq!(default_mode("gemini", false, true), AiMode::Codex);
    }
}
