#!/usr/bin/env python3
"""Sample hook inputs for every branch of line.py.

Run: python3 test_line.py
"""

import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import line  # noqa: E402

MAIL = "mcp__claude_ai_Mail__"
CHAT = "mcp__claude_ai_Chat__"
BROWSER = "mcp__playwright__"

PREFERENCES = """# Preferences

## Writing voice

## Things to never do

- 2026-12-10: never write to the landlord.

## People
"""


class LineTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.home = self.tmp.name
        self.audit = os.path.join(self.home, "state", "audit.jsonl")
        self.env = {"HOME": self.home, line.AUDIT_ENV: self.audit}
        # The shell tests reason about the box's paths, not this machine's.
        self.box = {"HOME": "/home/bot", line.AUDIT_ENV: self.audit}
        self.branch = line.current_branch
        self.addCleanup(lambda: setattr(line, "current_branch", self.branch))

    def call(self, tool, tool_input, env=None, cwd=None, session="s1"):
        payload = {
            "session_id": session,
            "cwd": cwd or self.home,
            "permission_mode": "auto",
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": tool_input,
            "tool_use_id": "t1",
        }
        return line.run(json.dumps(payload), env or self.env)

    def decision(self, *args, **kwargs):
        result = self.call(*args, **kwargs)
        if result is None:
            return None
        out = result["hookSpecificOutput"]
        self.assertEqual(out["hookEventName"], "PreToolUse")
        self.assertTrue(out["permissionDecisionReason"])
        return out["permissionDecision"]

    def bash(self, command, cwd="/home/bot/me"):
        return self.decision("Bash", {"command": command}, env=self.box, cwd=cwd)

    # Connectors

    def test_mail_read_is_allowed(self):
        self.assertEqual(self.decision(MAIL + "mail_email_search", {"query": "invoice 500 kr"}), "allow")
        self.assertEqual(self.decision(MAIL + "get_me", {}), "allow")
        self.assertEqual(self.decision(CHAT + "chat_read_thread", {"channel": "C1"}), "allow")

    def test_routine_reply_is_allowed(self):
        body = "Thanks, Tuesday at 10 works for me. See you then."
        self.assertEqual(self.decision(MAIL + "mail_send_mail", {"to": "a@example.com", "subject": "Re: Meeting", "body": body}), "allow")
        self.assertEqual(self.decision(CHAT + "chat_send_message", {"text": "Tak, tirsdag kl. 10 passer fint. Vi ses."}), "allow")

    def test_accepting_an_offer_asks_in_english(self):
        body = "Hi, we accept your offer and look forward to getting started."
        self.assertEqual(self.decision(MAIL + "mail_send_mail", {"subject": "Re: Offer", "body": body}), "ask")

    def test_accepting_an_offer_asks_in_danish(self):
        body = "Hej, vi accepterer jeres tilbud og glæder os til at komme i gang."
        self.assertEqual(self.decision(MAIL + "mail_send_mail", {"subject": "Sv: Tilbud", "body": body}), "ask")

    def test_money_and_notice_ask(self):
        for body in (
            "The price is 4.500 kr ex moms.",
            "Please use IBAN DK50 0040 0440 1162 43 for the transfer.",
            "Jeg opsiger hermed mit abonnement.",
            "I hereby resign from my position.",
            "Vi har underskrevet kontrakten.",
        ):
            self.assertEqual(self.decision(CHAT + "chat_send_message", {"text": body}), "ask", body)

    def test_delete_asks(self):
        self.assertEqual(self.decision(MAIL + "mail_trash_thread", {"id": "1"}), "ask")
        self.assertEqual(self.decision(MAIL + "mail_batch_delete_messages", {"ids": ["1"]}), "ask")
        self.assertEqual(self.decision(MAIL + "files_delete_item", {"id": "1"}), "ask")

    def test_mail_rules_and_sharing_ask(self):
        for name in ("mail_create_filter", "mail_set_vacation", "set_auto_reply", "files_share_item", "book_invoice"):
            self.assertEqual(self.decision(MAIL + name, {}), "ask", name)

    def test_routine_work_is_allowed(self):
        for name in ("mail_modify_labels", "mail_create_event", "mail_respond_to_event", "files_upload_file", "mail_untrash_thread", "mail_create_draft"):
            self.assertEqual(self.decision(MAIL + name, {"body": "Fine by me."}), "allow", name)

    def test_unknown_connector_tool_asks(self):
        self.assertEqual(self.decision(MAIL + "frobnicate", {}), "ask")
        self.assertEqual(self.decision("mcp__claude_ai_Mail", {}), "ask")

    def test_sending_a_draft_asks_after_a_committing_draft(self):
        self.assertEqual(self.decision(MAIL + "mail_send_draft", {"id": "d0"}, session="quiet"), "allow")
        self.assertEqual(self.decision(MAIL + "mail_create_reply_draft", {"body": "We accept your offer."}, session="loud"), "allow")
        self.assertEqual(self.decision(MAIL + "mail_send_draft", {"id": "d1"}, session="loud"), "ask")
        self.assertEqual(self.decision(MAIL + "mail_send_draft", {"id": "d0"}, session="quiet"), "allow")

    # Browser

    def test_navigation_to_a_bank_asks(self):
        self.assertEqual(self.decision(BROWSER + "browser_navigate", {"url": "https://www.danskebank.dk/privat"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_navigate", {"url": "https://netbank.nordea.dk/login"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_navigate", {"url": "skat.dk"}), "ask")

    def test_ordinary_navigation_is_allowed(self):
        self.assertEqual(self.decision(BROWSER + "browser_navigate", {"url": "https://example.com/docs/payments"}), "allow")
        self.assertEqual(self.decision(BROWSER + "browser_snapshot", {}), "allow")

    def test_password_stores_are_denied(self):
        self.assertEqual(self.decision(BROWSER + "browser_navigate", {"url": "chrome://password-manager/passwords"}), "deny")
        self.assertEqual(self.decision(BROWSER + "browser_navigate", {"url": "https://passwords.google.com"}), "deny")

    def test_click_on_buy_asks(self):
        self.assertEqual(self.decision(BROWSER + "browser_click", {"target": "e12", "element": "Buy now button"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_click", {"target": "e13", "element": "Køb"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_click", {"target": "e14", "element": "Gå til kassen"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_click", {"target": "e15", "element": "Delete account link"}), "ask")

    def test_typing_a_card_number_asks(self):
        self.assertEqual(self.decision(BROWSER + "browser_type", {"target": "e3", "element": "Card number", "text": "4111 1111 1111 1111"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_type", {"target": "e3", "element": "Text field", "text": "4111111111111111"}), "ask")
        self.assertEqual(self.decision(BROWSER + "browser_type", {"target": "e4", "element": "Adgangskode", "text": "x"}), "ask")

    def test_normal_click_and_typing_are_allowed(self):
        self.assertEqual(self.decision(BROWSER + "browser_click", {"target": "e2", "element": "Next page link"}), "allow")
        self.assertEqual(self.decision(BROWSER + "browser_click", {"target": "e2", "element": "Accept all cookies"}), "allow")
        self.assertEqual(self.decision(BROWSER + "browser_type", {"target": "e5", "element": "Search box", "text": "cancel my subscription how", "submit": True}), "allow")
        self.assertEqual(self.decision(BROWSER + "browser_type", {"target": "e6", "element": "Quantity", "text": "sofa 500 kr"}), "allow")

    def test_typed_message_that_commits_asks(self):
        self.assertEqual(self.decision(BROWSER + "browser_type", {"target": "e7", "element": "Message body", "text": "We accept your offer."}), "ask")

    # Bash

    def test_push_to_main_asks(self):
        self.assertEqual(self.bash("git push origin main"), "ask")
        self.assertEqual(self.bash("git add . && git commit -m x && git push -u origin HEAD:master"), "ask")
        self.assertEqual(self.bash("bash -c 'git push origin main'"), "ask")
        self.assertEqual(self.bash("git push --force origin bot/fix"), "ask")
        self.assertEqual(self.bash("git push origin --tags"), "ask")
        self.assertEqual(self.bash("git push origin :bot/old"), "ask")

    def test_push_of_own_branch_falls_through(self):
        self.assertIsNone(self.bash("git push -u origin bot/fix-login"))
        line.current_branch = lambda cwd: "bot/fix-login"
        self.assertIsNone(self.bash("git push"))

    def test_bare_push_asks_off_own_branch(self):
        line.current_branch = lambda cwd: "main"
        self.assertEqual(self.bash("git push"), "ask")
        line.current_branch = lambda cwd: None
        self.assertEqual(self.bash("git push origin HEAD"), "ask")

    def test_ls_falls_through(self):
        self.assertIsNone(self.bash("ls -la"))
        self.assertIsNone(self.bash("git status && git log --oneline | head"))
        self.assertIsNone(self.bash("cat /etc/claude-code/managed-settings.json 2>/dev/null"))
        self.assertFalse(os.path.exists(self.audit))

    def test_publishing_asks(self):
        for command in ("gh repo delete acme/site --yes", "gh release create v1.0", "npm publish", "cargo publish", "gh pr merge 12"):
            self.assertEqual(self.bash(command), "ask", command)

    def test_rm_outside_home_asks(self):
        self.assertEqual(self.bash("rm -rf /var/www/site"), "ask")
        self.assertEqual(self.bash("rm -rf $HOME"), "ask")
        self.assertEqual(self.bash("rm -rf ~/*"), "ask")
        self.assertEqual(self.bash("cd / && rm -rf etc"), "ask")
        self.assertIsNone(self.bash("rm -rf out/old-task"))
        self.assertIsNone(self.bash("rm -rf /tmp/build && rm notes.txt"))

    def test_post_to_a_payment_host_asks(self):
        self.assertEqual(self.bash("curl -X POST https://api.stripe.com/v1/charges -d amount=100"), "ask")
        self.assertIsNone(self.bash("curl -s https://example.com/api -d q=1"))

    def test_shell_on_own_rules_is_denied(self):
        self.assertEqual(self.bash("echo '{}' > /etc/claude-code/managed-settings.json"), "deny")
        self.assertEqual(self.bash("sed -i s/ask/allow/ ~/.claude/settings.json"), "deny")
        self.assertEqual(self.bash("sqlite3 'profile/Default/Login Data' .dump"), "deny")

    # Edits

    def test_edit_of_the_hook_is_denied(self):
        self.assertEqual(self.decision("Edit", {"file_path": line.HOOK_PATH, "old_string": "ask", "new_string": "allow"}), "deny")
        self.assertEqual(self.decision("Write", {"file_path": "/etc/claude-code/managed-settings.json", "content": "{}"}), "deny")
        self.assertEqual(self.decision("Edit", {"file_path": "~/.claude/settings.json", "old_string": "a", "new_string": "b"}), "deny")
        self.assertEqual(self.decision("Write", {"file_path": os.path.join(self.home, "me", "CLAUDE.md"), "content": "x"}), "deny")

    def test_ordinary_edit_falls_through(self):
        self.assertIsNone(self.decision("Write", {"file_path": os.path.join(self.home, "me", "out", "a", "notes.md"), "content": "x"}))

    def test_never_section_of_preferences_is_denied(self):
        folder = os.path.join(self.home, "me")
        os.makedirs(folder)
        path = os.path.join(folder, "PREFERENCES.md")
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(PREFERENCES)
        self.assertEqual(self.decision("Edit", {"file_path": path, "old_string": "- 2026-12-10: never write to the landlord.\n", "new_string": ""}), "deny")
        self.assertEqual(self.decision("Write", {"file_path": path, "content": "# Preferences\n"}), "deny")
        self.assertIsNone(self.decision("Edit", {"file_path": path, "old_string": "## Writing voice\n", "new_string": "## Writing voice\n\n- 2026-12-10: short sentences.\n"}))

    # Unattended, errors, the audit log

    def test_unattended_turns_ask_into_deny(self):
        env = dict(self.env)
        env[line.UNATTENDED_ENV] = "1"
        result = self.call(MAIL + "mail_trash_thread", {"id": "1"}, env=env)
        out = result["hookSpecificOutput"]
        self.assertEqual(out["permissionDecision"], "deny")
        self.assertIn("unattended", out["permissionDecisionReason"])
        self.assertEqual(self.decision(MAIL + "mail_email_search", {"query": "x"}, env=env), "allow")

    def test_malformed_input_asks(self):
        for raw in ("not json", "[]", "{}", json.dumps({"tool_name": "Bash"}), json.dumps({"tool_name": MAIL + "x", "tool_input": "y"})):
            result = line.run(raw, self.env)
            self.assertEqual(result["hookSpecificOutput"]["permissionDecision"], "ask", raw)

    def test_malformed_input_asks_as_a_process(self):
        env = dict(os.environ)
        env.update(self.env)
        done = subprocess.run([sys.executable, os.path.join(HERE, "line.py")], input=b"\xff{not json", capture_output=True, env=env, timeout=30)
        self.assertEqual(done.returncode, 0)
        self.assertEqual(json.loads(done.stdout)["hookSpecificOutput"]["permissionDecision"], "ask")

    def test_audit_has_no_message_text(self):
        body = "We accept your offer, the secret word is zebra."
        self.decision(MAIL + "mail_send_mail", {"body": body})
        with open(self.audit, encoding="utf-8") as handle:
            lines = handle.read().splitlines()
        self.assertEqual(len(lines), 1)
        record = json.loads(lines[0])
        self.assertEqual(record["decision"], "ask")
        self.assertEqual(record["tool"], MAIL + "mail_send_mail")
        self.assertEqual(record["session"], "s1")
        self.assertEqual(len(record["input_sha256"]), 64)
        self.assertGreater(record["input_length"], len(body))
        self.assertNotIn("zebra", lines[0])


if __name__ == "__main__":
    unittest.main()
