//! AST-based shell command analysis and structured rule evaluation powered by `tree-sitter-bash`.

use std::path::Path;

use regex::Regex;
use serde::Serialize;
use tree_sitter::{Node, Parser};

use crate::config::{ApprovalConfig, ShellRule, ShellRuleEffect};

/// A single extracted simple command within a shell pipeline or command list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedSimpleCommand {
    /// Original slice from the command string (trimmed).
    pub raw: String,
    /// Unquoted executable/command name.
    pub program: String,
    /// Unquoted argument tokens following `program`.
    pub args: Vec<String>,
}

impl ParsedSimpleCommand {
    /// Return normalized `"program arg1 arg2"` representation.
    pub fn normalized(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }

    /// Return joined arguments string for `args_regex` evaluation.
    pub fn joined_args(&self) -> String {
        self.args.join(" ")
    }
}

/// Structural breakdown of a shell command string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommandAnalysis {
    pub commands: Vec<ParsedSimpleCommand>,
    pub parse_error: bool,
    pub has_risky_construct: bool,
}

/// Decision produced by [`evaluate_shell_policy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandPolicyOutcome {
    Allow,
    Deny(String),
    Ask,
}

/// Parse a POSIX/Bash command string into simple commands and risk flags.
pub fn analyze_shell_command(input: &str) -> ParsedCommandAnalysis {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return ParsedCommandAnalysis {
            commands: Vec::new(),
            parse_error: true,
            has_risky_construct: false,
        };
    }

    let mut parser = Parser::new();
    let language = tree_sitter_bash::LANGUAGE.into();
    if parser.set_language(&language).is_err() {
        return ParsedCommandAnalysis {
            commands: Vec::new(),
            parse_error: true,
            has_risky_construct: false,
        };
    }

    let Some(tree) = parser.parse(trimmed, None) else {
        return ParsedCommandAnalysis {
            commands: Vec::new(),
            parse_error: true,
            has_risky_construct: false,
        };
    };

    let root = tree.root_node();
    let mut analysis = ParsedCommandAnalysis {
        commands: Vec::new(),
        parse_error: root.has_error(),
        has_risky_construct: false,
    };

    visit_node(root, trimmed.as_bytes(), &mut analysis);
    if analysis.commands.is_empty() {
        analysis.parse_error = true;
    }
    analysis
}

fn visit_node(node: Node<'_>, source: &[u8], analysis: &mut ParsedCommandAnalysis) {
    match node.kind() {
        "ERROR" | "MISSING" => {
            analysis.parse_error = true;
        }
        "command_substitution"
        | "process_substitution"
        | "subshell"
        | "heredoc_redirect"
        | "herestring_redirect" => {
            analysis.has_risky_construct = true;
        }
        "file_redirect" => {
            if redirect_is_output(node, source) {
                analysis.has_risky_construct = true;
            }
            return;
        }
        "variable_assignment" => {
            if is_sensitive_env_assignment(node, source) {
                analysis.has_risky_construct = true;
            }
        }
        "command" => {
            if let Some(cmd) = extract_simple_command(node, source) {
                if is_meta_executor(&cmd) {
                    analysis.has_risky_construct = true;
                }
                analysis.commands.push(cmd);
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit_node(child, source, analysis);
    }
}

fn redirect_is_output(node: Node<'_>, source: &[u8]) -> bool {
    let text = node_text(node, source);
    text.contains('>')
}

fn is_sensitive_env_assignment(node: Node<'_>, source: &[u8]) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "variable_name" {
            let name = node_text(child, source);
            return matches!(
                name,
                "PATH" | "LD_PRELOAD" | "LD_LIBRARY_PATH" | "IFS" | "BASH_ENV" | "ENV"
            );
        }
    }
    false
}

fn extract_simple_command(node: Node<'_>, source: &[u8]) -> Option<ParsedSimpleCommand> {
    let mut program = None;
    let mut args = Vec::new();
    let mut cursor = node.walk();

    for child in node.children(&mut cursor) {
        match child.kind() {
            "command_name" => {
                program = Some(unquote_token(node_text(child, source)));
            }
            "variable_assignment"
            | "file_redirect"
            | "heredoc_redirect"
            | "herestring_redirect" => {}
            _ if child.is_named() => {
                let text = unquote_token(node_text(child, source));
                if !text.is_empty() {
                    args.push(text);
                }
            }
            _ => {}
        }
    }

    let program = program.filter(|p| !p.is_empty())?;
    let raw = node_text(node, source).trim().to_string();
    Some(ParsedSimpleCommand { raw, program, args })
}

fn is_meta_executor(cmd: &ParsedSimpleCommand) -> bool {
    let base = program_basename(&cmd.program);
    if matches!(base, "eval" | "source" | "." | "exec" | "xargs") {
        return true;
    }
    if matches!(base, "sh" | "bash" | "dash" | "zsh") {
        return cmd
            .args
            .iter()
            .any(|arg| arg == "-c" || arg.starts_with("-c") || arg == "-lc");
    }
    false
}

fn program_basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
}

fn node_text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or_default()
}

fn unquote_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

/// Evaluate a shell command against deny lists, AST safety, structured rules, and allow prefixes.
pub fn evaluate_shell_policy(cmd: &str, cfg: &ApprovalConfig) -> CommandPolicyOutcome {
    let trimmed = cmd.trim();
    if matches_any_prefix_or_phrase(trimmed, &cfg.shell_deny_prefixes) {
        return CommandPolicyOutcome::Deny(
            "command blocked by shell_deny_prefixes policy".to_string(),
        );
    }

    let analysis = analyze_shell_command(trimmed);
    for simple in &analysis.commands {
        if matches_any_prefix_or_phrase(&simple.raw, &cfg.shell_deny_prefixes)
            || matches_any_prefix_or_phrase(&simple.normalized(), &cfg.shell_deny_prefixes)
        {
            return CommandPolicyOutcome::Deny(
                "command blocked by shell_deny_prefixes policy".to_string(),
            );
        }
        if matches_rule_effect(simple, &cfg.shell_rules, ShellRuleEffect::Deny) {
            return CommandPolicyOutcome::Deny(format!(
                "command `{}` blocked by shell_rules policy",
                simple.program
            ));
        }
    }

    if analysis.parse_error || analysis.commands.is_empty() {
        return CommandPolicyOutcome::Ask;
    }
    if analysis.has_risky_construct && !cfg.allow_shell_metachars_auto_approve {
        return CommandPolicyOutcome::Ask;
    }

    let all_allowed = analysis
        .commands
        .iter()
        .all(|simple| is_simple_command_allowed(simple, cfg));
    if all_allowed {
        CommandPolicyOutcome::Allow
    } else {
        CommandPolicyOutcome::Ask
    }
}

/// Check whether a full shell command matches a session command-prefix rule safely.
pub fn matches_session_command_prefix(cmd: &str, prefix: &str, allow_metachars: bool) -> bool {
    let p = prefix.trim();
    if p.is_empty() {
        return false;
    }
    let analysis = analyze_shell_command(cmd);
    if analysis.parse_error || analysis.commands.is_empty() {
        return false;
    }
    if analysis.has_risky_construct && !allow_metachars {
        return false;
    }
    analysis.commands.iter().all(|simple| {
        command_matches_prefix(&simple.normalized(), p) || command_matches_prefix(&simple.raw, p)
    })
}

fn is_simple_command_allowed(simple: &ParsedSimpleCommand, cfg: &ApprovalConfig) -> bool {
    if matches_rule_effect(simple, &cfg.shell_rules, ShellRuleEffect::Ask) {
        return false;
    }
    if matches_rule_effect(simple, &cfg.shell_rules, ShellRuleEffect::Allow) {
        return true;
    }
    matches_any_prefix(&simple.normalized(), &cfg.shell_allow_prefixes)
        || matches_any_prefix(&simple.raw, &cfg.shell_allow_prefixes)
}

fn matches_rule_effect(
    simple: &ParsedSimpleCommand,
    rules: &[ShellRule],
    target_effect: ShellRuleEffect,
) -> bool {
    let base = program_basename(&simple.program);
    let args = simple.joined_args();
    rules.iter().any(|rule| {
        if rule.effect != target_effect {
            return false;
        }
        let rule_prog = rule.program.trim();
        if rule_prog != simple.program && rule_prog != base {
            return false;
        }
        match rule.args_regex.as_deref() {
            Some(pattern) => Regex::new(pattern).is_ok_and(|re| re.is_match(&args)),
            None => true,
        }
    })
}

/// Return true if `cmd` starts with or contains any configured deny prefix/phrase.
pub fn matches_any_prefix_or_phrase(cmd: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pat| {
        let p = pat.trim();
        !p.is_empty() && (command_matches_prefix(cmd, p) || cmd.contains(p))
    })
}

/// Return true if `cmd` starts with any configured prefix at a whitespace boundary.
pub fn matches_any_prefix(cmd: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|prefix| {
        let p = prefix.trim();
        !p.is_empty() && command_matches_prefix(cmd, p)
    })
}

/// Word-boundary prefix match (`"git status"` matches `"git status --short"`, not `"git status2"`).
pub fn command_matches_prefix(cmd: &str, prefix: &str) -> bool {
    if !cmd.starts_with(prefix) {
        return false;
    }
    match cmd.as_bytes().get(prefix.len()) {
        None => true,
        Some(b) => b.is_ascii_whitespace(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_chained_or_metachar_bypass_attempts() {
        let cfg = ApprovalConfig::default();

        assert_eq!(
            evaluate_shell_policy("git status", &cfg),
            CommandPolicyOutcome::Allow
        );
        assert_eq!(
            evaluate_shell_policy("git status --short", &cfg),
            CommandPolicyOutcome::Allow
        );
        assert_eq!(
            evaluate_shell_policy("git status && rm -rf ./tmp_foo", &cfg),
            CommandPolicyOutcome::Ask
        );
        assert!(matches!(
            evaluate_shell_policy("git status && rm -rf /", &cfg),
            CommandPolicyOutcome::Deny(_)
        ));
        assert_eq!(
            evaluate_shell_policy("git status; echo $(whoami)", &cfg),
            CommandPolicyOutcome::Ask
        );
        assert_eq!(
            evaluate_shell_policy("git status > /tmp/out", &cfg),
            CommandPolicyOutcome::Ask
        );
        assert_eq!(
            evaluate_shell_policy("git status \"unclosed", &cfg),
            CommandPolicyOutcome::Ask
        );
        assert_eq!(
            evaluate_shell_policy("sh -c 'git status'", &cfg),
            CommandPolicyOutcome::Ask
        );
    }

    #[test]
    fn pipeline_requires_every_stage_allowed_and_supports_regex_rules() {
        let mut cfg = ApprovalConfig::default();
        assert_eq!(
            evaluate_shell_policy("git status | head -n 5", &cfg),
            CommandPolicyOutcome::Ask
        );

        cfg.shell_rules.push(ShellRule {
            effect: ShellRuleEffect::Allow,
            program: "head".into(),
            args_regex: Some(r"^-n\s+\d+$".into()),
        });
        assert_eq!(
            evaluate_shell_policy("git status | head -n 5", &cfg),
            CommandPolicyOutcome::Allow
        );

        cfg.shell_rules.push(ShellRule {
            effect: ShellRuleEffect::Allow,
            program: "cargo".into(),
            args_regex: Some(r"^(check|test)(\s|$)".into()),
        });
        cfg.shell_rules.push(ShellRule {
            effect: ShellRuleEffect::Deny,
            program: "cargo".into(),
            args_regex: Some(r"^publish(\s|$)".into()),
        });
        assert_eq!(
            evaluate_shell_policy("cargo test --lib", &cfg),
            CommandPolicyOutcome::Allow
        );
        assert_eq!(
            evaluate_shell_policy("cargo build", &cfg),
            CommandPolicyOutcome::Ask
        );
        assert!(matches!(
            evaluate_shell_policy("cargo publish --dry-run", &cfg),
            CommandPolicyOutcome::Deny(_)
        ));
    }

    #[test]
    fn session_prefix_cannot_be_bypassed_with_and_chain() {
        assert!(matches_session_command_prefix(
            "cargo test --lib",
            "cargo test",
            false
        ));
        assert!(!matches_session_command_prefix(
            "cargo test && rm -rf .",
            "cargo test",
            false
        ));
        assert!(!matches_session_command_prefix(
            "cargo test $(id)",
            "cargo test",
            false
        ));
    }
}
