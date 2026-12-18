use super::*;

/// An AI may suggest an existing setup round or a message for the user to send.
/// Neither form performs an action when it arrives.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiOption {
    pub label: String,
    pub round: Option<String>,
    pub prompt: Option<String>,
}

impl Engine {
    pub fn replace_options(
        &mut self,
        revision: u64,
        options: Vec<AiOption>,
        now: Instant,
    ) -> Result<(), (u16, &'static str)> {
        if revision != self.revision {
            return Err((409, "the stage changed; read yugodo_suggestions again"));
        }
        if !options.is_empty() && (!self.enabled() || self.rounds.is_empty()) {
            return Err((409, "suggestion bubbles are not active"));
        }
        if !matches!(options.len(), 0 | 2 | 3) {
            return Err((
                400,
                "supply two or three options, or an empty array to restore automatic suggestions",
            ));
        }
        for option in &options {
            if !valid_text(&option.label, 72) {
                return Err((400, "a bubble label must contain 1 to 72 characters"));
            }
            match (option.round.as_deref(), option.prompt.as_deref()) {
                (Some(round), None)
                    if round != ROOT
                        && round != TALK_AI
                        && self.rounds.iter().any(|r| r.id == round) => {}
                (None, Some(prompt)) if valid_text(prompt, 1200) => {}
                _ => {
                    return Err((
                        400,
                        "supply one current setup round or a prompt of 1 to 1200 characters per bubble",
                    ));
                }
            }
        }
        if self.ai_options == options {
            return Ok(());
        }
        self.ai_options = options;
        self.ai_generation += 1;
        self.path.clear();
        self.set_collapsed(false, false);
        self.set_collapsed(true, false);
        if !self.relist(self.settled_at(now)) {
            self.revision += 1;
        }
        Ok(())
    }

    pub(super) fn apply_ai_options(&self, rounds: &mut [Round]) {
        if self.ai_options.is_empty() {
            return;
        }
        let mut bubbles = Vec::new();
        for (index, option) in self.ai_options.iter().enumerate() {
            let id = format!("ai:{index}");
            let label = Words::same(option.label.trim());
            if let Some(prompt) = &option.prompt {
                bubbles.push(Bubble {
                    prompt: Some(Words::same(prompt.trim())),
                    ..Bubble::new(id, "message", label, "prompt")
                });
            } else if let Some(round) = rounds
                .iter()
                .find(|r| Some(r.id) == option.round.as_deref())
            {
                bubbles.push(Bubble {
                    round: Some(round.id),
                    ..Bubble::new(id, "sparkles", label, "enter")
                });
            } else {
                // An offered route disappeared with its source. Restore the stage's own choices.
                return;
            }
        }
        if let Some(root) = rounds.iter_mut().find(|r| r.id == ROOT)
            && let Some(talk) = root
                .bubbles
                .iter()
                .find(|bubble| bubble.kind == "chat_link")
        {
            bubbles.push(talk.clone());
            root.bubbles = bubbles;
        }
    }
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= limit
        && !value.chars().any(|c| c.is_control() && c != '\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_options_are_explicit_revision_bound_and_follow_the_scene() {
        let mut engine = Engine::new(Memory::default());
        let mut facts = Facts {
            character: Character::Shown { rigged: true },
            model: Some("first".into()),
            phone_pairing: true,
            ..Default::default()
        };
        let start = Instant::now();
        engine.update(&facts, start);
        let now = start + SETTLE;
        engine.update(&facts, now);
        let revision = engine.revision();
        let options = vec![
            AiOption {
                label: "Pair".into(),
                round: Some("phone".into()),
                prompt: None,
            },
            AiOption {
                label: "Adjust".into(),
                round: None,
                prompt: Some("Adjust the light".into()),
            },
        ];
        assert!(
            engine
                .replace_options(revision - 1, options.clone(), now)
                .is_err()
        );
        let mut invalid = options.clone();
        invalid[0].round = Some("missing".into());
        assert!(engine.replace_options(revision, invalid, now).is_err());
        engine.replace_options(revision, options, now).unwrap();
        let root = &engine.rounds()[0].bubbles;
        assert_eq!(root.len(), 3);
        assert_eq!(root[0].round, Some("phone"));
        assert_eq!(root[1].prompt.as_ref().unwrap().en, "Adjust the light");
        assert_eq!(root[2].kind, "chat_link");
        let pushed = engine.revision();
        engine.update(&facts, now);
        assert_eq!(engine.revision(), pushed);
        facts.scene = Some("different".into());
        engine.update(&facts, now);
        assert!(
            !engine.rounds()[0]
                .bubbles
                .iter()
                .any(|b| b.id.starts_with("ai:"))
        );
        let old = engine.revision();
        facts.scene = Some("another scene, same menu".into());
        engine.update(&facts, now);
        assert!(engine.revision() > old);
        assert!(engine.replace_options(old, Vec::new(), now).is_err());
    }
}
