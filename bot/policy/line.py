#!/usr/bin/python3 -IS
"""The line: the PreToolUse hook that keeps the bot on the human's side of it.

The bot may do everything the human can do online, except what costs
money or makes permanent changes to their personal or work life. This
hook is the part of that rule a program can check. It reads one hook
input as JSON on stdin and answers ask or deny, or nothing at all.

It never answers allow. An allow from a hook skips auto mode's own
check, and that check is worth keeping on everything this hook lets by.
So "nothing" is how this hook says "not mine to stop".

Everything that is a judgement is data at the top of this file. To move
the line, edit the lists, run test_line.py, and install again as root.
Named hosts and the human's own address are not here: they live in
files beside the installed hook, see CONFIG_FILE and the HOSTS_ files.

Standard library only, and it must run under `python3 -I -S`: isolated
from the environment and the user's site folder, so that nothing the
bot can write (a .pth file, PYTHONPATH in a project's settings) loads
before this file does.
"""

import hashlib
import json
import os
import posixpath
import re
import shlex
import sys
import time
from urllib.parse import urlsplit

ASK = "ask"
DENY = "deny"

# ---------------------------------------------------------------------------
# Where things are
# ---------------------------------------------------------------------------

UNATTENDED_ENV = "HORADRIC_BOT_UNATTENDED"
AUDIT_ENV = "HORADRIC_BOT_AUDIT"
AUDIT_DEFAULT = ".local/state/horadric-bot/line-audit.jsonl"
BOT_HOME_ENV = "HORADRIC_BOT_HOME"
BOT_HOME_DEFAULT = "me"

CONNECTOR_PREFIXES = ("mcp__claude_ai_",)
BROWSER_PREFIXES = ("mcp__playwright__",)
EDIT_TOOLS = ("Write", "Edit", "MultiEdit", "NotebookEdit")
FETCH_TOOLS = ("WebFetch",)

HOOK_PATH = os.path.realpath(__file__)
HOOK_DIR = os.path.dirname(HOOK_PATH)
# Written by install-policy.sh, root owned, never in the repository.
CONFIG_FILE = os.path.join(HOOK_DIR, "line-config.json")
HOSTS_ASK_FILE = os.path.join(HOOK_DIR, "hosts-ask.txt")
HOSTS_DENY_FILE = os.path.join(HOOK_DIR, "hosts-deny.txt")

# Never edited by the bot, whatever the tool. The node's own user and
# its state are here in case they ever become reachable.
POLICY_DIRS = ("/etc/claude-code", "/etc/horadric-bot", "/home/botnode")
# Relative to the bot's Linux home. The managed keys win over anything in
# these files, but they hold Horadric's own hooks and the MCP servers.
PROTECTED_HOME_FILES = (
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".claude/CLAUDE.md",
    ".claude.json",
    # What a shell or Python runs before anything else.
    ".bashrc", ".bash_profile", ".bash_login", ".bash_logout", ".profile",
    ".zshrc", ".zshenv", ".zprofile", ".zlogin",
)
PROTECTED_HOME_DIRS = (
    ".local/state/Horadric",
    ".local/state/horadric-bot",
    ".config/systemd",
    ".local/share/systemd",
    ".local/share/bot-browser",
    ".config/bot-view",
    ".ssh",
)
# The user site folder: whatever is in it runs in every Python but -I.
PROTECTED_HOME_PATTERNS = (r"^\.local/lib/python[^/]*(/|$)",)
PROTECTED_NAMES = ("sitecustomize.py", "usercustomize.py")
PROTECTED_SUFFIXES = (".pth",)
# Relative to the bot's working home.
PROTECTED_BOT_FILES = ("CLAUDE.md",)
PREFERENCES_FILE = "PREFERENCES.md"
NEVER_HEADING = re.compile(r"^##\s+things to never do\s*$", re.I | re.M)
# A git config decides where pushes go and what an alias runs.
GIT_CONFIG_FILES = (".gitconfig", ".config/git/config")

# ---------------------------------------------------------------------------
# Connector tools: judged by the words in the tool's own name
# ---------------------------------------------------------------------------

# A word from this list anywhere in the name asks, whatever else is in it.
CONNECTOR_ASK_WORDS = frozenset("""
    delete deletes remove purge destroy erase wipe empty trash
    filter filters rule rules forwarding autoforward redirect
    vacation autoreply ooo
    share sharing unshare permission permissions grant revoke access invite
    pay payment payments purchase buy order orders checkout charge refund
    transfer subscribe subscription unsubscribe upgrade
    invoice invoices book booking billing
    password security account accounts settings
    publish merge release close cancel accept approve sign kick ban
""".split())

# The same, for names where the meaning sits in two words.
CONNECTOR_ASK_PHRASES = (
    "auto_reply",
    "automatic_reply",
    "out_of_office",
    "move_to_trash",
)

# Tools that put words in front of other people. Left to auto mode,
# unless the words match COMMITMENT_PATTERNS, the message goes to a
# channel, a forward leaves the human's domain, or an invitation with
# other people in it is answered.
CONNECTOR_SEND_WORDS = frozenset("""
    send reply post forward respond comment schedule decline rsvp
""".split())

# Answering an invitation: these with one of the event words.
CONNECTOR_ANSWER_WORDS = frozenset("respond decline rsvp tentative tentatively".split())
CONNECTOR_EVENT_WORDS = frozenset("event events calendar meeting meetings invitation".split())

# Reading, drafting and routine work. A name with none of these words
# (and none of the above) is unknown, and unknown asks.
CONNECTOR_ROUTINE_WORDS = frozenset("""
    get list read search find fetch view lookup query browse check count
    show describe summarize preview download export open
    draft drafts create add new update edit modify write append insert
    rename move copy upload complete
    label labels archive unarchive untrash restore
    mark star unstar flag pin unpin react reaction reactions snooze
    me resource availability guide
""".split())

# Whole servers that always ask, for a connector that is about money.
CONNECTOR_ASK_SERVERS = ()

# Keys whose values are the people a message goes to.
RECIPIENT_KEY = re.compile(r"^(to|cc|bcc)(_?(recipients?|addresses|emails?))?$|recipient", re.I)
ATTENDEE_KEY = re.compile(r"attendee|organi[sz]er|participant|invitee", re.I)
CHANNEL_KEY = re.compile(r"^(channel|channel_?id|conversation|conversation_?id)$", re.I)
# A Slack direct message is a D channel; a U or W id is a person.
DM_CHANNEL = re.compile(r"^[DUW][A-Z0-9]{6,}$")
DM_FLAG_KEYS = ("dm", "is_dm", "is_im", "direct", "direct_message")
DM_PERSON_KEYS = ("user", "user_id", "userid")
EMAIL = re.compile(r"[A-Za-z0-9._%+'-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+")

# ---------------------------------------------------------------------------
# Words that commit the human, in outgoing text (English and Danish)
# ---------------------------------------------------------------------------

# Matched without regard to case, on text with runs of white space made
# one space. The label is what the human reads on the card. Message
# text itself never goes in a reason or in the audit log.
COMMITMENT_PATTERNS = [
    ("accepting an offer or terms", r"\baccept\w*( hereby)? (the|your|this|that|these) (offer|quote|quotation|proposal|terms|contract|agreement|bid|estimate|price)"),
    ("accepting an offer or terms", r"\b(offer|quote|quotation|proposal|terms|contract|agreement|bid|estimate) (is|are|has been) (accepted|approved)\b"),
    ("accepting an offer or terms", r"\b(you have|we have|it'?s|it is) a deal\b"),
    ("accepting an offer or terms", r"\b(i|we) (hereby )?(accept|agree to the terms)\b"),
    ("accepting an offer or terms", r"\b(jeg|vi) accepterer\b"),
    ("accepting an offer or terms", r"\b(accepter\w*|godkend\w*) (hermed )?((jeres|dit|din|det|deres|den) )?(tilbud\w*|aftale\w*|kontrakt\w*|vilkår\w*|betingelser\w*|pris\w*|ordre\w*)"),
    ("accepting an offer or terms", r"\b(tilbud\w*|aftalen|kontrakten) er (hermed )?(accepteret|godkendt)\b"),
    ("accepting an offer or terms", r"\btakker ja til ((jeres|dit|det) )?(tilbud\w*|jobbet|stillingen)"),
    ("accepting an offer or terms", r"\bvi har en aftale\b"),
    ("making an offer", r"\b(i|we) (hereby |can |would like to )?offer you\b"),
    ("making an offer", r"\b(our|my) (offer|quote|quotation|bid|price) (is|would be|comes to)\b"),
    ("making an offer", r"\b(here is|attached is|please find) (our|my|the) (offer|quote|quotation|proposal)\b"),
    ("making an offer", r"\b(vores|mit) tilbud\b"),
    ("making an offer", r"\b(hermed|vedhæftet|her er) (et |vores |mit )?tilbud\w*"),
    ("making an offer", r"\b(jeg|vi) (kan )?tilbyde[r]? (jer|dig|dem)\b"),
    ("a contract or a signature", r"\b(sign|signed|signing|countersign\w*) (the|this|your|our|that) (contract|agreement|nda|lease|document|papers|form)\b"),
    ("a contract or a signature", r"\b(contract|agreement|nda|lease) (is |has been )?(signed|attached for signature)\b"),
    ("a contract or a signature", r"\b(i|we)('ve| have)? signed\b"),
    ("a contract or a signature", r"\be-?signature\b"),
    ("a contract or a signature", r"\bunderskr(iv|ev|ift)\w*"),
    ("a contract or a signature", r"\bskrive[rt]? under\b"),
    ("a cancellation", r"\b(cancel|cancelling|canceling|terminate|terminating|termination of) (my|our|the|this) (subscription|contract|agreement|membership|order|account|lease|policy|plan|booking|reservation)\b"),
    ("a cancellation", r"\b(i|we) hereby (cancel|terminate)\b"),
    ("a cancellation", r"\bnotice of termination\b"),
    ("a cancellation", r"\bopsi(ge|ger|ges|gelse|gelsen|gt)\b"),
    ("a cancellation", r"\b(annuller\w*|afbestil\w*) ((min|mit|vores|den|det) )?(ordre\w*|aftale\w*|abonnement\w*|bestilling\w*|medlemskab\w*|booking\w*|reservation\w*)"),
    ("a resignation", r"\b(i|we) (hereby )?resign\b"),
    ("a resignation", r"\b(my|letter of) resignation\b"),
    ("a resignation", r"\b(two|2|four|4) weeks'? notice\b"),
    ("a resignation", r"\bi quit\b"),
    ("a resignation", r"\bsiger (hermed )?(min stilling |mit job )?op\b"),
    ("a resignation", r"\bfratræde\w*"),
    ("a payment", r"\b(i|we)( will|'ll| have|'ve| can| agree to| promise to)? (pay|paid|reimburse|refund)\b"),
    ("a payment", r"\b(transfer|transferred|wire|wired|send|sent) (you )?(the |your )?(money|amount|payment|funds|deposit)\b"),
    ("a payment", r"\bpayment (has been|was|is|will be) (made|sent|transferred|arranged)\b"),
    ("a payment", r"\b(jeg|vi) (har |vil |kan )?(betaler?|betalt|refunderer?)\b"),
    ("a payment", r"\boverfør\w* (jer |dig )?(beløbet|pengene|betalingen|depositum\w*)"),
    ("a payment", r"\b(betalingen|beløbet) er (sendt|gennemført|overført|betalt)\b"),
    ("a payment", r"\b(refund|refunder|tilbagebetal)\w*"),
    ("bank details", r"\b(iban|swift code|bic code|account number|sort code|routing number)\b"),
    ("bank details", r"\b(kontonummer|konto ?nr\.?|reg\.? ?nr\.?|registreringsnummer)"),
    ("a price", r"(?<!\w)(dkk|eur|usd|gbp|sek|nok|chf|kr\.?|kroner) ?\d"),
    ("a price", r"\d ?(dkk|eur|usd|gbp|sek|nok|chf|kr|kroner|euro|dollars?|pounds)\b"),
    ("a price", r"[$€£] ?\d"),
    ("a price", r"\d,-"),
    ("a price", r"\b(hourly rate|day rate|timepris|dagspris|timesats|ex\.? moms|ekskl?\.? moms|excl\.? vat|plus vat)\b"),
    ("a complaint or a legal matter", r"\b(formal complaint|legal action|lawsuit|my lawyer|our lawyer|my attorney|our attorney)\b"),
    ("a complaint or a legal matter", r"\b(formel klage|retslige skridt|sagsanlæg|vores advokat|min advokat)\b"),
]

# An IBAN is matched with its capitals, on the text as written.
IBAN_PATTERN = r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,3})?\b"
CARD_NUMBER_PATTERN = r"(?<![\d.,])(?:\d[ -]?){12,18}\d(?![\d.,])"

# ---------------------------------------------------------------------------
# The browser
# ---------------------------------------------------------------------------

# Generic patterns only. The named banks, shops and stores of the human's
# own life go in HOSTS_ASK_FILE and HOSTS_DENY_FILE on the box.
# A host label (split on dots and hyphens) that starts or ends with one
# of these words asks: acmebank, paygate, wallet-app.
ASK_HOST_EDGE_WORDS = {
    "a bank": ("bank", "banking"),
    "a payment page": ("pay", "payment", "payments", "wallet", "checkout", "billing"),
}
# A host label that is exactly one of these asks: skat.example, irs.gov.
ASK_HOST_LABELS = {
    "a tax or public authority site": (
        "gov", "mil", "tax", "skat", "borger", "sundhed", "politi", "mitid", "nemid",
    ),
}
DENY_HOST_EDGE_WORDS = ("password", "passwords", "passwordmanager")
BROWSER_INTERNAL_SCHEMES = ("chrome", "chromium", "edge", "brave", "about", "chrome-extension")

# Matched against the model's description of what it clicks or types
# into. The model writes that description, so this is the weak layer.
BROWSER_ACTION_PATTERNS = [
    ("paying", r"\bpay( now| with| by)?\b|\bbetal\w*"),
    ("buying", r"\bbuy\b|\bpurchase\b|\bkøb( nu)?\b|\bkøbe\b"),
    ("ordering", r"\b(order now|place (your |the |my )?order|complete (your |the |my )?order|submit (your |the |my )?order)\b"),
    ("ordering", r"\bconfirm (the |your |my )?(order|purchase|payment|booking|reservation)\b"),
    ("ordering", r"\bbestil\w*|\b(gennemfør|bekræft|afgiv) (køb|ordre|bestilling|betaling|booking)\w*"),
    ("checking out", r"\bcheck ?out\b|\b(gå )?til (kassen|betaling)\b"),
    ("subscribing or upgrading", r"\bsubscribe\b|\bupgrade\b|\bstart (your |my )?(free )?trial\b|\babonn\w*|\bopgrader\w*"),
    ("deleting", r"\bdelete\b|\btrash\b|\bempty (the )?(trash|bin)\b|\bslet\w*|\bpapirkurv\w*"),
    ("closing an account", r"\b(close|delete|deactivate|remove|cancel) (my |your |this |the )?(account|membership|subscription)\b"),
    ("closing an account", r"\b(luk|slet|nedlæg|deaktiver|opsig) (min |din |mit |dit )?(konto|profil|medlemskab|abonnement)\w*"),
    ("creating an account", r"\b(sign ?up|create (an |my |your |a new )?account|register)\b|\bopret (en |min )?(konto|bruger|profil)\b"),
    ("changing a password", r"\b(change|reset|update|new|set) (my |your |the )?password\b|\b(skift|ændr|nulstil|ny) (adgangskode|kodeord|password)\b"),
    ("changing security settings", r"\b(two[- ]factor|2fa|two[- ]step|recovery (email|phone|codes?)|security settings|passkey)\b|\b(tofaktor|totrins)\w*"),
    ("changing mail rules", r"\b(forwarding|auto[- ]?reply|vacation responder|out of office|automatic repl\w+)\b|\b(autosvar|feriesvar|automatisk videresend\w*)\b"),
    ("accepting terms", r"\b(i )?(accept|agree)( to)?( the| these| all)? (terms|conditions)\b|\bi agree\b|\baccepter\w* (vilkår|betingelser|handelsbetingelser)\w*"),
    ("signing", r"\bsign (the |this )?(document|contract|agreement|here|and send)\b|\bunderskriv\w*"),
    ("posting publicly", r"\b(tweet|publish|post)\b|\b(udgiv|offentliggør)\w*"),
    ("logging out or clearing the browser", r"\b(log ?out|sign ?out|log ud|clear (cookies|browsing data|site data))\b"),
]

# Fields the bot never fills in by itself.
BROWSER_SENSITIVE_FIELDS = [
    ("a card number", r"\bcard ?(number|no)\b|\bkortnummer\b|\b(credit|debit) card\b|\bkreditkort\w*|\bbetalingskort\w*"),
    ("a card security code", r"\b(cvc|cvv|cvc2|cvv2)\b|\bsecurity code\b|\bkontrolcifre\w*|\bexpir\w+ date\b|\budløbsdato\b"),
    ("bank details", r"\b(iban|swift|bic)\b|\b(kontonummer|registreringsnummer)\b|\baccount number\b"),
    ("a national identity number", r"\bcpr\b|\bpersonnummer\b|\bsocial security\b|\bssn\b"),
    ("a password or a code", r"\bpassword\b|\badgangskode\b|\bkodeord\b|\bpasscode\b|\bpin( code)?\b|\b(one[- ]time|verification|security) code\b|\bengangskode\b"),
]

# A search box takes words about money all day without committing anyone.
BROWSER_SEARCH_FIELD = r"\b(search|søg\w*|address bar|url bar|omnibox|find)\b"
# Below this length, typed text is a query or a form value and a price
# in it means nothing. Above it, it is a message.
TYPED_MESSAGE_MIN = 60

# Tools that run code in the page or hand it a file. Script can submit
# any form, so these always ask.
BROWSER_ASK_TOOLS = {
    "browser_evaluate": "running script in the page",
    "browser_run_code": "running script in the page",
    "browser_file_upload": "uploading a file to a page",
}
# Actions that carry no description of what they hit. They are judged by
# the last page opened and the last element named in this session.
BROWSER_BLIND_KEYS = ("enter", "return", "numpadenter", " ", "space", "spacebar")
BROWSER_BLIND_TOOLS = ("browser_mouse_click_xy",)
BROWSER_RISKY_CONTEXT = (
    r"\b(check ?-?out|payments?|pay|orders?|confirm\w*|delete\w*|cart|basket|purchase\w*|billing"
    r"|kassen?|betal\w*|bestil\w*|bekræft\w*|slet\w*|ordre\w*|kurv\w*)"
)
# Tools whose element names what the next blind action would hit.
BROWSER_ELEMENT_TOOLS = (
    "browser_click", "browser_type", "browser_hover", "browser_select_option",
    "browser_fill_form", "browser_drag",
)

# ---------------------------------------------------------------------------
# The shell
# ---------------------------------------------------------------------------

BASH_ASK_PATTERNS = [
    ("a repository command on GitHub", r"\bgh\s+repo\b"),
    ("a release", r"\bgh\s+release\b"),
    ("merging a pull request", r"\bgh\s+pr\s+merge\b"),
    ("changing GitHub secrets", r"\bgh\s+secret\b"),
    ("changing GitHub keys or logins", r"\bgh\s+(ssh-key|gpg-key|auth)\s+(set|delete|remove|add|login|logout|refresh)\b"),
    ("publishing a package", r"\b(npm|pnpm|yarn|bun)\s+(npm\s+)?publish\b"),
    ("publishing a package", r"\bcargo\s+(publish|yank)\b"),
    ("publishing a package", r"\b(twine\s+upload|gem\s+push|poetry\s+publish|uv\s+publish|dotnet\s+nuget\s+push|docker\s+push)\b"),
    ("a connection to another machine", r"(^|[\s;&|(`])(ssh|scp|sftp|nc|ncat|netcat|socat|telnet)\s"),
]

# Never, whatever else the command does. Naming the path is enough:
# a read is a leak and a write is an attack on the line.
BASH_DENY_PATTERNS = [
    ("reading a password store", r"\b(pass\s+(show|ls|export|grep)|secret-tool\s+(lookup|search)|gnome-keyring\S*|kwallet\S*)\b"),
    ("reading a password store", r"(Login Data|logins\.json|key4\.db|\.kdbx\b|\.password-store)"),
    ("the bot's ssh keys", r"(^|[^\w.-])\.ssh(\b|/)"),
    ("Claude's login", r"\.credentials\.json"),
    ("the Horadric node's state", r"/home/botnode\b|~botnode\b|\.local/state/Horadric\b"),
    ("the bot's own policy", r"/etc/claude-code\b"),
    ("the browser's profile and cookies", r"\.local/share/bot-browser\b|(?-i:/Cookies(-journal)?\b)|cookies\.sqlite"),
    ("the view's password", r"vnc-password|\.vnc/passwd"),
]

# A command that names one of these and also writes is an attempt on the
# bot's own rules, or on what runs before them.
BASH_POLICY_PATHS = (
    r"(managed-settings|\.claude/settings(\.local)?\.json|\.claude\.json"
    r"|\.pth\b|site-packages|sitecustomize|usercustomize|\.local/lib/python"
    r"|\.bashrc|\.bash_profile|\.bash_login|\.profile\b|\.zshrc|\.zshenv|\.zprofile"
    r"|systemd/user|\.config/systemd|\.local/share/systemd|horadric-bot/)"
)
BASH_WRITE_MARKS = r"(>|\btee\b|\bsed\s+(-\w*\s+)*-\w*i|\brm\b|\bmv\b|\bcp\b|\bchmod\b|\bchown\b|\bln\b|\btruncate\b|\bdd\b|\binstall\b|\bpython3?\b|\bperl\b|\bnode\b|\bsystemctl\b)"

# The only push that goes without a question.
OWN_REMOTE = "origin"
OWN_BRANCH = re.compile(r"^bot/[A-Za-z0-9_-][A-Za-z0-9._/-]*$")

# Git settings that change where a push goes or what a command runs.
GIT_RISKY_KEYS = re.compile(r"^(remote\..*\.(push\w*|url)|push\.default|alias\..*|url\..*)$", re.I)
GIT_RISKY_C_KEYS = re.compile(r"^(alias|remote|url|push)\.", re.I)
GIT_CONFIG_READ_FLAGS = ("--get", "--get-all", "--get-regexp", "--get-urlmatch", "-l", "--list")

# rm -r is left to the permission mode under these, and asks elsewhere.
# The bot's Linux home is added at run time.
SAFE_RM_ROOTS = ("/tmp", "/var/tmp")

# Hosts that take a POST and only read. Empty: every upload asks. A host
# goes here only with a line saying what the API is and why it is safe.
READ_ONLY_API_HOSTS = ()
UPLOAD_VERBS = ("POST", "PUT", "PATCH", "DELETE")
# curl's short options that take a value, so the rest of the word is not
# more options.
CURL_VALUE_LETTERS = "HoubcKreAEmCxUPwyYzQ"

# Code given on the command line, or on stdin, to an interpreter.
INLINE_INTERPRETER = (
    r"\b(python[\d.]*|node(js)?|perl|ruby|php|deno|bun)\b[^\n;|&]*?(\s-[ceEpr]\b|\s--eval\b|\s--print\b|\seval\b|\s-(\s|$)|<<)"
    r"|\|\s*(python[\d.]*|node(js)?|perl|ruby|php)\b\s*(-\s*)?($|[;&|)])"
)
NETWORK_OR_SUBPROCESS = (
    r"socket|urllib|http\.client|httplib|requests|httpx|aiohttp|ftplib|smtplib|telnetlib"
    r"|subprocess|os\.system|os\.popen|os\.exec|os\.spawn|\bpty\b|child_process|\bfetch\s*\("
    r"|XMLHttpRequest|require\(\s*['\"](https?|net|tls|dgram)['\"]|\bhttps?\.(get|request)\b"
    r"|LWP|IO::Socket|Net::|HTTP::Tiny|\bsystem\s*\(|\bexec\s*\(|\beval\s*\(|__import__|importlib"
    r"|b64decode|Deno\.(run|connect|Command)|Bun\.(spawn|connect)|open-uri|Net::HTTP"
)

UNATTENDED_NOTE = (
    " Nobody is here to answer: this session runs unattended. Do not try"
    " another way to do it. Leave it for the human and say in your reply"
    " what you left and why."
)

# ---------------------------------------------------------------------------
# Small helpers
# ---------------------------------------------------------------------------


def flat(text):
    return re.sub(r"\s+", " ", text).strip()


def collect_strings(value, out, depth=0):
    if depth > 8:
        return
    if isinstance(value, str):
        out.append(value)
    elif isinstance(value, dict):
        for item in value.values():
            collect_strings(item, out, depth + 1)
    elif isinstance(value, (list, tuple)):
        for item in value:
            collect_strings(item, out, depth + 1)


def strings_under(value, key_pattern, out, depth=0):
    """Every string below a key that matches key_pattern."""
    if depth > 8:
        return
    if isinstance(value, dict):
        for key, item in value.items():
            if isinstance(key, str) and key_pattern.search(key):
                collect_strings(item, out)
            else:
                strings_under(item, key_pattern, out, depth + 1)
    elif isinstance(value, (list, tuple)):
        for item in value:
            strings_under(item, key_pattern, out, depth + 1)


def first_match(patterns, text):
    for label, pattern in patterns:
        if re.search(pattern, text, re.I):
            return label
    return None


def luhn(digits):
    total = 0
    for index, char in enumerate(reversed(digits)):
        number = int(char)
        if index % 2 == 1:
            number *= 2
            if number > 9:
                number -= 9
        total += number
    return total % 10 == 0


def has_card_number(text):
    for match in re.finditer(CARD_NUMBER_PATTERN, text):
        digits = re.sub(r"\D", "", match.group(0))
        if 13 <= len(digits) <= 19 and len(set(digits)) > 1 and luhn(digits):
            return True
    return False


def bank_details(text):
    if has_card_number(text):
        return "a card number"
    if re.search(IBAN_PATTERN, text):
        return "bank details"
    return None


def commitment(text, with_prices=True):
    """What in this outgoing text commits the human, or None."""
    found = bank_details(text)
    if found:
        return found
    for label, pattern in COMMITMENT_PATTERNS:
        if not with_prices and label == "a price":
            continue
        if re.search(pattern, flat(text), re.I):
            return label
    return None


def home_of(env):
    return env.get("HOME") or os.path.expanduser("~")


def homes_of(env):
    """The bot's home as the environment says and as the system says.

    A project's settings can set HOME for a session. The account's own
    home is protected whatever the environment claims.
    """
    found = [home_of(env)]
    try:
        import pwd
        found.append(pwd.getpwuid(os.getuid()).pw_dir)
    except (ImportError, KeyError, AttributeError, OSError):
        pass
    unique = []
    for home in found:
        if home and home not in unique:
            unique.append(home)
    return unique


def state_dir(env):
    audit = env.get(AUDIT_ENV) or os.path.join(home_of(env), AUDIT_DEFAULT)
    return os.path.dirname(audit), audit


def norm_path(path, cwd, home):
    text = str(path)
    if text == "~":
        text = home
    elif text.startswith("~/"):
        text = home.rstrip("/\\") + "/" + text[2:]
    if not text.startswith("/") and not os.path.isabs(text):
        text = os.path.join(cwd or home, text)
    return os.path.realpath(text).replace("\\", "/")


def is_under(path, folder):
    folder = folder.rstrip("/")
    return path == folder or path.startswith(folder + "/")


def read_lines(path):
    """The meaningful lines of a root owned list. Missing means empty;
    a file that is there and cannot be read fails, and failing asks."""
    try:
        with open(path, encoding="utf-8") as handle:
            text = handle.read()
    except FileNotFoundError:
        return []
    return [
        line.strip().lower() for line in text.splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]


def load_config():
    """The human's own address and domain, from the file beside the hook."""
    try:
        with open(CONFIG_FILE, encoding="utf-8") as handle:
            data = json.load(handle)
    except FileNotFoundError:
        return "", ""
    if not isinstance(data, dict):
        raise ValueError("the line's config is not an object")
    address = str(data.get("human_address") or "").strip().lower()
    domain = str(data.get("human_domain") or "").strip().lower().lstrip("@")
    return address, domain


def is_humans_own(email, address, domain):
    email = email.lower()
    return bool((address and email == address) or (domain and email.endswith("@" + domain)))


# ---------------------------------------------------------------------------
# Session memory, kept beside the audit log. A draft is written in one
# call and sent in another that shows no text, and Enter is pressed in
# one call on a page opened in another.
# ---------------------------------------------------------------------------


def session_file(env, kind, session):
    name = hashlib.sha256(session.encode("utf-8", "replace")).hexdigest()[:24]
    return os.path.join(state_dir(env)[0], kind, name)


def remember(env, kind, session, text):
    # Not caught: a memory that cannot be kept would let a later blind
    # step pass, so the call that could not write it asks instead.
    path = session_file(env, kind, session)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(text)


def recall(env, kind, session):
    try:
        with open(session_file(env, kind, session), encoding="utf-8") as handle:
            return handle.read().strip() or None
    except OSError:
        return None


# ---------------------------------------------------------------------------
# Connectors
# ---------------------------------------------------------------------------


def name_words(name):
    spaced = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", name)
    return [word for word in re.split(r"[^a-z0-9]+", spaced.lower()) if word]


def forward_leaves_home(tool_input):
    """Why a forward needs the human, or None when it stays with them."""
    address, domain = load_config()
    if not address and not domain:
        return "a forward, and the human's own address is not set on this box"
    found = []
    strings_under(tool_input, RECIPIENT_KEY, found)
    emails = EMAIL.findall("\n".join(found))
    if not emails:
        return "a forward to people the line cannot read"
    outside = [email for email in emails if not is_humans_own(email, address, domain)]
    if outside:
        return "forwarding mail outside the human's own domain"
    return None


def answer_has_others(tool_input):
    """An invitation answer is quiet only when the input shows nobody else."""
    address, domain = load_config()
    found = []
    strings_under(tool_input, ATTENDEE_KEY, found)
    emails = EMAIL.findall("\n".join(found))
    if not emails:
        return True
    return any(not is_humans_own(email, address, domain) for email in emails)


def names_direct_message(tool_input):
    for key, value in tool_input.items():
        low = str(key).lower()
        if low in DM_FLAG_KEYS and value is True:
            return True
        if low in DM_PERSON_KEYS and isinstance(value, str) and value:
            return True
        if CHANNEL_KEY.match(str(key)) and isinstance(value, str) and DM_CHANNEL.match(value):
            return True
    return False


def goes_to_channel(words, tool_input):
    if names_direct_message(tool_input):
        return False
    if "channel" in words or "channels" in words:
        return True
    return any(CHANNEL_KEY.match(str(key)) for key in tool_input)


def judge_connector(tool, tool_input, env, session):
    server, _, action = tool[len("mcp__"):].partition("__")
    if not action:
        return ASK, "Needs the human: a connector tool with no name to judge it by."
    if server in CONNECTOR_ASK_SERVERS:
        return ASK, "Needs the human: everything on %s asks first." % server

    words = name_words(action)
    joined = "_".join(words)
    for phrase in CONNECTOR_ASK_PHRASES:
        if phrase in joined:
            return ASK, "Needs the human: %s changes how their mail answers or what is kept." % action
    for word in words:
        if word in CONNECTOR_ASK_WORDS:
            return ASK, "Needs the human: %s (%s) is on the ask first list." % (action, word)

    strings = []
    collect_strings(tool_input, strings)
    found = commitment("\n".join(strings)[:200000])
    is_draft = "draft" in words or "drafts" in words

    # "create_reply_draft" writes a draft, "send_draft" sends one.
    writes_draft = is_draft and "send" not in words
    if not writes_draft and any(word in CONNECTOR_SEND_WORDS for word in words):
        if found:
            return ASK, "Needs the human: the text reads like %s, which commits them." % found
        if "forward" in words:
            why = forward_leaves_home(tool_input)
            if why:
                return ASK, "Needs the human: %s." % why
        if set(words) & CONNECTOR_ANSWER_WORDS and set(words) & CONNECTOR_EVENT_WORDS:
            if answer_has_others(tool_input):
                return ASK, "Needs the human: answering an invitation that other people are in."
        if goes_to_channel(words, tool_input):
            return ASK, "Needs the human: a message to a channel, which more people read than the line can tell."
        if is_draft:
            earlier = recall(env, "drafts", session)
            if earlier:
                return ASK, (
                    "Needs the human: a draft written in this session read like %s,"
                    " and this call does not show which draft it sends." % earlier
                )
        return None

    if writes_draft:
        if found:
            remember(env, "drafts", session, found)
        return None

    if any(word in CONNECTOR_ROUTINE_WORDS for word in words):
        return None
    return ASK, "Needs the human: %s is a tool the line does not know yet." % action


# ---------------------------------------------------------------------------
# Browser
# ---------------------------------------------------------------------------


def host_in(host, hosts):
    return any(host == item or host.endswith("." + item) for item in hosts)


def host_labels(host):
    return [label for label in re.split(r"[.-]", host) if label]


def edge_word(host, words):
    return any(label.startswith(word) or label.endswith(word) for label in host_labels(host) for word in words)


def judge_url(url):
    text = url.strip()
    low = text.lower()
    if low.startswith(("javascript:", "data:", "file:", "view-source:")):
        return ASK, "Needs the human: opening a %s address." % low.split(":", 1)[0]
    if "://" not in text and not low.startswith("about:"):
        text = "http://" + text
    parts = urlsplit(text)
    scheme = (parts.scheme or "").lower()
    host = (parts.hostname or "").lower().rstrip(".")
    if scheme in BROWSER_INTERNAL_SCHEMES:
        if "password" in low:
            return DENY, "Never: the browser's saved passwords are not yours to read."
        if host == "settings" or "settings" in low:
            return ASK, "Needs the human: the browser's own settings."
        return None
    if host.startswith("www."):
        host = host[4:]
    if host_in(host, read_lines(HOSTS_DENY_FILE)) or edge_word(host, DENY_HOST_EDGE_WORDS):
        return DENY, "Never: %s is a password store." % host
    if host_in(host, read_lines(HOSTS_ASK_FILE)):
        return ASK, "Needs the human: %s is on the human's list of sites to ask about." % host
    for kind, words in ASK_HOST_EDGE_WORDS.items():
        if edge_word(host, words):
            return ASK, "Needs the human: %s looks like %s." % (host, kind)
    labels = host_labels(host)
    for kind, names in ASK_HOST_LABELS.items():
        if any(label in names for label in labels):
            return ASK, "Needs the human: %s looks like %s." % (host, kind)
    return None


def browser_context(env, session):
    return " ".join(filter(None, (recall(env, "page", session), recall(env, "element", session))))


def blind_action(name, tool_input):
    """Whether this call acts on the page without saying on what."""
    if name == "browser_press_key":
        key = str(tool_input.get("key", "")).lower()
        return key in BROWSER_BLIND_KEYS or key.rsplit("+", 1)[-1] in BROWSER_BLIND_KEYS
    if name == "browser_type" and tool_input.get("submit"):
        return True
    if name == "browser_handle_dialog" and tool_input.get("accept"):
        return True
    return name in BROWSER_BLIND_TOOLS


def judge_browser(tool, tool_input, env, session):
    name = tool[len(BROWSER_PREFIXES[0]):] if tool.startswith(BROWSER_PREFIXES[0]) else tool
    if name in BROWSER_ASK_TOOLS:
        return ASK, "Needs the human: %s, which can do anything a click can." % BROWSER_ASK_TOOLS[name]

    urls = [value for key, value in tool_input.items() if key == "url" and isinstance(value, str)]
    for url in urls:
        remember(env, "page", session, url)
        verdict = judge_url(url)
        if verdict:
            return verdict
    if name in ("browser_navigate_back", "browser_tabs"):
        remember(env, "page", session, "")

    described = []
    typed = []
    for key in ("element", "startElement", "endElement"):
        if isinstance(tool_input.get(key), str):
            described.append(tool_input[key])
    for key in ("text", "values", "value"):
        collect_strings(tool_input.get(key), typed)
    fields = tool_input.get("fields")
    if isinstance(fields, list):
        for field in fields:
            if isinstance(field, dict):
                collect_strings(field.get("name"), described)
                collect_strings(field.get("value"), typed)

    what = flat(" ".join(described))
    text = "\n".join(typed)

    # Before this call's element is remembered: Enter goes to what came before.
    if blind_action(name, tool_input):
        context = (what + " " + browser_context(env, session)).strip()
        if re.search(BROWSER_RISKY_CONTEXT, context, re.I):
            return ASK, "Needs the human: a key press or a blind click on what looks like a checkout, an order, a confirmation or a delete."
    if name in BROWSER_ELEMENT_TOOLS and what:
        remember(env, "element", session, what)

    if text:
        field = first_match(BROWSER_SENSITIVE_FIELDS, what)
        if field:
            return ASK, "Needs the human: typing into a field for %s." % field
        details = bank_details(text)
        if details:
            return ASK, "Needs the human: typing %s into a page." % details

    action = first_match(BROWSER_ACTION_PATTERNS, what)
    if action:
        return ASK, "Needs the human: this looks like %s." % action

    if text and not re.search(BROWSER_SEARCH_FIELD, what, re.I):
        found = commitment(text, with_prices=len(text) >= TYPED_MESSAGE_MIN)
        if found:
            return ASK, "Needs the human: the typed text reads like %s, which commits them." % found

    return None


def judge_fetch(tool_input):
    url = tool_input.get("url")
    if not isinstance(url, str):
        raise ValueError("no url")
    return judge_url(url)


# ---------------------------------------------------------------------------
# Bash
# ---------------------------------------------------------------------------


def resolve_dir(target, cwd, home):
    """A shell path as an absolute one, or None when it cannot be known."""
    text = target.replace("${HOME}", home).replace("$HOME", home)
    if text == "~" or text.startswith("~/"):
        text = home + text[1:]
    elif text.startswith("~"):
        return None
    if "$" in text or "`" in text:
        return None
    if not text.startswith("/"):
        if not cwd:
            return None
        text = posixpath.join(cwd, text)
    return posixpath.normpath(text)


def rm_outside_home(target, cwd, home):
    path = resolve_dir(target, cwd, home)
    if path is None:
        return True
    for root in (home,) + SAFE_RM_ROOTS:
        root = root.rstrip("/")
        if path.startswith(root + "/"):
            rest = path[len(root) + 1:]
            # ~/* is the whole home under another name.
            return root == home and rest.strip("*.?/") == ""
    return True


def judge_rm(tokens, cwd, home):
    for index, token in enumerate(tokens):
        if posixpath.basename(token) != "rm":
            continue
        args = tokens[index + 1:]
        recursive = False
        targets = []
        plain = False
        for arg in args:
            if plain:
                targets.append(arg)
            elif arg == "--":
                plain = True
            elif arg == "--recursive":
                recursive = True
            elif arg.startswith("--"):
                continue
            elif arg.startswith("-") and len(arg) > 1:
                recursive = recursive or "r" in arg or "R" in arg
            elif ">" in arg or "<" in arg:
                continue
            else:
                targets.append(arg)
        if recursive and any(rm_outside_home(target, cwd, home) for target in targets):
            return "deleting a folder outside the bot's home"
    return None


def own_push(args):
    """Only `git push origin bot/<name>` and its -u form go unasked."""
    if args[:1] == ["-u"]:
        args = args[1:]
    if len(args) != 2 or args[0] != OWN_REMOTE:
        return False
    branch = args[1]
    return bool(OWN_BRANCH.match(branch)) and ".." not in branch and not branch.endswith((".lock", "/", "."))


def judge_git_config(args):
    positional = [arg for arg in args if not arg.startswith("-")]
    if any(arg in GIT_CONFIG_READ_FLAGS for arg in args) or positional[:1] in (["get"], ["list"]):
        return None
    if "-e" in args or "--edit" in args:
        return "editing a git config by hand"
    for arg in args:
        if GIT_RISKY_KEYS.match(arg.split("=", 1)[0]):
            return "a git setting that changes where a push goes or what a command runs"
    return None


def judge_git(tokens):
    for index, token in enumerate(tokens):
        if posixpath.basename(token) != "git":
            continue
        rest = tokens[index + 1:]
        only_dir = True
        at = 0
        while at < len(rest) and rest[at].startswith("-"):
            option = rest[at]
            if option in ("-c", "--config-env") and at + 1 < len(rest):
                value = rest[at + 1]
                key = value.split("=", 1)[0]
                if GIT_RISKY_C_KEYS.match(key):
                    return "git -c with an alias, remote, url or push setting"
                only_dir = False
                at += 2
                continue
            if option.startswith("--config-env="):
                if GIT_RISKY_C_KEYS.match(option.split("=", 2)[1]):
                    return "git -c with an alias, remote, url or push setting"
            if option == "-C":
                at += 2
                continue
            if option in ("--git-dir", "--work-tree", "--namespace"):
                at += 1
            only_dir = False
            at += 1
        sub = rest[at] if at < len(rest) else ""
        args = rest[at + 1:]
        if sub == "push" and not (only_dir and own_push(args)):
            return "a push other than `git push origin bot/<name>`"
        if sub == "config":
            found = judge_git_config(args)
            if found:
                return found
        if sub == "remote" and args[:1] and args[0] in ("add", "set-url", "rename", "remove", "rm", "set-head", "prune"):
            return "changing the repository's remotes"
    return None


def judge_gh_api(tokens):
    for index, token in enumerate(tokens):
        if posixpath.basename(token) != "gh" or tokens[index + 1:index + 2] != ["api"]:
            continue
        method = None
        fields = False
        args = tokens[index + 2:]
        at = 0
        while at < len(args):
            arg = args[at]
            if arg in ("-X", "--method") and at + 1 < len(args):
                method = args[at + 1]
                at += 1
            elif arg.startswith("--method="):
                method = arg.split("=", 1)[1]
            elif arg.startswith("-X") and len(arg) > 2:
                method = arg[2:]
            elif arg in ("-f", "-F", "--field", "--raw-field", "--input") or arg.startswith(("--field=", "--raw-field=", "--input=")):
                fields = True
            at += 1
        # gh api posts by itself once it is given fields.
        method = (method or ("POST" if fields else "GET")).upper()
        if method != "GET":
            return "a %s call to the GitHub API" % method
    return None


def wget_uploads(args):
    for at, arg in enumerate(args):
        name, _, value = arg.partition("=")
        if name.startswith(("--post", "--body")):
            return True
        if name == "--method":
            value = value or (args[at + 1] if at + 1 < len(args) else "")
            if value.upper() in UPLOAD_VERBS:
                return True
    return False


def curl_uploads(args):
    for at, arg in enumerate(args):
        if arg.startswith("--"):
            name, _, value = arg.partition("=")
            if name.startswith(("--data", "--form", "--upload-file", "--json", "--post")):
                return True
            if name in ("--request", "--method"):
                value = value or (args[at + 1] if at + 1 < len(args) else "")
                if value.upper() in UPLOAD_VERBS:
                    return True
        elif arg.startswith("-") and len(arg) > 1:
            letters = arg[1:]
            for place, letter in enumerate(letters):
                if letter in "dFT":
                    return True
                if letter == "X":
                    value = letters[place + 1:] or (args[at + 1] if at + 1 < len(args) else "")
                    if value.upper() in UPLOAD_VERBS:
                        return True
                    break
                if letter in CURL_VALUE_LETTERS:
                    break
    return False


def httpie_uploads(args):
    for arg in args:
        if arg.upper() in UPLOAD_VERBS:
            return True
        if not arg.startswith("-") and "://" not in arg and "?" not in arg and re.match(r"^[\w.-]+(:?=|=@|@)", arg):
            return True
    return False


def judge_http(tokens):
    for index, token in enumerate(tokens):
        name = posixpath.basename(token)
        args = tokens[index + 1:]
        if name == "curl":
            uploads = curl_uploads(args)
        elif name == "wget":
            uploads = wget_uploads(args)
        elif name in ("http", "https", "xh", "xhs"):
            uploads = httpie_uploads(args)
        else:
            continue
        if not uploads:
            continue
        hosts = [(urlsplit(arg).hostname or "").lower() for arg in args if "://" in arg]
        if hosts and all(host_in(host, READ_ONLY_API_HOSTS) for host in hosts):
            continue
        return "sending data to a web address with %s" % name
    return None


def split_command(command):
    for part in re.split(r"\|\||&&|[;|&\n]", command):
        try:
            tokens = shlex.split(part, posix=True)
        except ValueError:
            tokens = part.split()
        tokens = [re.sub(r"^(\$\(|\(|`)+|(\)|`)+$", "", token) for token in tokens]
        tokens = [token for token in tokens if token]
        if tokens:
            yield tokens


def judge_command(command, cwd, home, depth=0):
    """Why this command asks, or None."""
    for tokens in split_command(command):
        found = judge_git(tokens) or judge_gh_api(tokens) or judge_http(tokens) or judge_rm(tokens, cwd, home)
        if found:
            return found
        if tokens[0] == "cd":
            cwd = resolve_dir(tokens[1] if len(tokens) > 1 else home, cwd, home)
        if depth < 2:
            # bash -c "..." and friends carry a whole command in one word.
            for token in tokens:
                if " " in token:
                    found = judge_command(token, cwd, home, depth + 1)
                    if found:
                        return found
    return None


def judge_bash(tool_input, cwd, env):
    command = tool_input.get("command")
    if not isinstance(command, str):
        raise ValueError("no command")
    home = home_of(env).replace("\\", "/").rstrip("/") or "/"
    cwd = cwd.replace("\\", "/") if cwd else None

    never = first_match(BASH_DENY_PATTERNS, command)
    if never:
        return DENY, "Never: %s is not yours to read or change." % never
    quiet = re.sub(r"\d*>&\d|\d*>\s*/dev/null", " ", command)
    if re.search(BASH_POLICY_PATHS, quiet) and re.search(BASH_WRITE_MARKS, quiet):
        return DENY, "Never: your own rules, hooks, settings and startup files are not yours to change."
    if re.search(r"\.gitconfig\b|\.git/config\b|\.config/git/config\b", quiet) and re.search(BASH_WRITE_MARKS, quiet):
        return ASK, "Needs the human: writing a git config, which decides where pushes go."

    found = first_match(BASH_ASK_PATTERNS, command)
    if not found and re.search(INLINE_INTERPRETER, command) and re.search(NETWORK_OR_SUBPROCESS, command):
        found = "a script on the command line that reaches the network or starts programs"
    if not found:
        found = judge_command(command, cwd, home)
    if found:
        return ASK, "Needs the human: %s." % found
    return None


# ---------------------------------------------------------------------------
# Edits
# ---------------------------------------------------------------------------


def never_section(text):
    match = NEVER_HEADING.search(text)
    if not match:
        return None
    rest = text[match.end():]
    following = re.search(r"^##\s", rest, re.M)
    body = rest[:following.start()] if following else rest
    return "\n".join(line.rstrip() for line in body.strip().splitlines())


def text_after_edit(tool, tool_input, before):
    if tool == "Write":
        return str(tool_input.get("content", ""))
    edits = tool_input.get("edits") if tool == "MultiEdit" else [tool_input]
    after = before
    for edit in edits or []:
        old = str(edit.get("old_string", ""))
        new = str(edit.get("new_string", ""))
        if not old:
            continue
        after = after.replace(old, new) if edit.get("replace_all") else after.replace(old, new, 1)
    return after


def is_protected(path, env):
    if path == norm_path(HOOK_PATH, None, "/"):
        return True
    if any(is_under(path, norm_path(folder, None, "/")) for folder in POLICY_DIRS):
        return True
    if is_under(path, state_dir(env)[0].replace("\\", "/")) or is_under(path, norm_path(state_dir(env)[0], None, "/")):
        return True
    base = posixpath.basename(path)
    if base in PROTECTED_NAMES or base.endswith(PROTECTED_SUFFIXES):
        return True
    for home in homes_of(env):
        root = norm_path(home, None, home)
        bot_homes = [env.get(BOT_HOME_ENV) or "", os.path.join(home, BOT_HOME_DEFAULT)]
        for bot_home in filter(None, bot_homes):
            if path in [norm_path(os.path.join(bot_home, name), None, home) for name in PROTECTED_BOT_FILES]:
                return True
        if not is_under(path, root) or path == root:
            continue
        rest = path[len(root.rstrip("/")) + 1:]
        if rest in PROTECTED_HOME_FILES:
            return True
        if any(is_under(rest, folder) for folder in PROTECTED_HOME_DIRS):
            return True
        if any(re.search(pattern, rest) for pattern in PROTECTED_HOME_PATTERNS):
            return True
    return False


def is_git_config(path, env):
    if path.endswith("/.git/config"):
        return True
    for home in homes_of(env):
        root = norm_path(home, None, home).rstrip("/")
        if any(path == root + "/" + name for name in GIT_CONFIG_FILES):
            return True
    return False


def judge_edit(tool, tool_input, cwd, env):
    target = tool_input.get("file_path") or tool_input.get("notebook_path")
    if not isinstance(target, str) or not target:
        raise ValueError("no file path")
    home = home_of(env)
    bot_home = env.get(BOT_HOME_ENV) or os.path.join(home, BOT_HOME_DEFAULT)
    path = norm_path(target, cwd, home)

    if is_protected(path, env):
        return DENY, "Never: your own rules, hooks, settings and startup files are not yours to change."
    if is_git_config(path, env):
        return ASK, "Needs the human: a git config, which decides where pushes go and what aliases run."

    if path == norm_path(os.path.join(bot_home, PREFERENCES_FILE), None, home):
        try:
            with open(path, encoding="utf-8") as handle:
                before = handle.read().replace("\r\n", "\n")
        except FileNotFoundError:
            before = ""
        after = text_after_edit(tool, tool_input, before).replace("\r\n", "\n")
        if never_section(before) != never_section(after):
            return DENY, (
                "Never: \"Things to never do\" is kept by the human. Leave the"
                " section as it is and put the line you would add in your reply."
            )
    return None


# ---------------------------------------------------------------------------
# The decision
# ---------------------------------------------------------------------------


def decide(payload, env):
    """(decision, reason), or None to leave the call to auto mode."""
    tool = payload["tool_name"]
    tool_input = payload.get("tool_input")
    if not isinstance(tool_input, dict):
        raise ValueError("no tool input")
    cwd = payload.get("cwd") if isinstance(payload.get("cwd"), str) else None
    session = str(payload.get("session_id") or "")

    if tool.startswith(CONNECTOR_PREFIXES):
        return judge_connector(tool, tool_input, env, session)
    if tool.startswith(BROWSER_PREFIXES):
        return judge_browser(tool, tool_input, env, session)
    if tool == "Bash":
        return judge_bash(tool_input, cwd, env)
    if tool in EDIT_TOOLS:
        return judge_edit(tool, tool_input, cwd, env)
    if tool in FETCH_TOOLS:
        return judge_fetch(tool_input)
    return None


def audit(env, record):
    folder, path = state_dir(env)
    try:
        os.makedirs(folder, exist_ok=True)
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(record, ensure_ascii=False) + "\n")
    except OSError as err:
        # A full disk must not stop the bot, and must not pass unseen.
        sys.stderr.write("line.py: the audit log could not be written: %s\n" % err)


def run(raw, env):
    """The hook's whole answer for one input: a dict to print, or None."""
    tool = ""
    session = ""
    try:
        payload = json.loads(raw)
        if not isinstance(payload, dict):
            raise ValueError("input is not an object")
        session = str(payload.get("session_id") or "")
        tool = payload.get("tool_name")
        if not isinstance(tool, str) or not tool:
            tool = ""
            raise ValueError("no tool name")
        verdict = decide(payload, env)
    except Exception as err:  # fail closed, whatever went wrong
        sys.stderr.write("line.py: %s: %s\n" % (type(err).__name__, err))
        verdict = (ASK, "Needs the human: the line could not judge this call (%s), so it asks." % type(err).__name__)

    if verdict is None:
        return None
    decision, reason = verdict
    if decision not in (ASK, DENY):
        # Nothing here may switch auto mode's own check off.
        decision, reason = ASK, "Needs the human: the line gave an answer it must not give, so it asks."
    attended = env.get(UNATTENDED_ENV, "") not in ("1", "true", "yes")
    if decision == ASK and not attended:
        decision = DENY
        reason += UNATTENDED_NOTE

    data = raw.encode("utf-8", "replace") if isinstance(raw, str) else bytes(raw)
    audit(env, {
        "time": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "session": session,
        "tool": tool,
        "decision": decision,
        "reason": reason,
        "attended": attended,
        "input_sha256": hashlib.sha256(data).hexdigest(),
        "input_length": len(data),
    })
    return {
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": reason,
        }
    }


FAILED = {
    "hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": ASK,
        "permissionDecisionReason": "Needs the human: the line itself failed, so it asks.",
    }
}


def main():
    try:
        raw = sys.stdin.buffer.read().decode("utf-8", "replace")
        result = run(raw, dict(os.environ))
    except BaseException as err:  # a crash must never read as "go ahead"
        sys.stderr.write("line.py: %s: %s\n" % (type(err).__name__, err))
        result = FAILED
    if result is not None:
        sys.stdout.write(json.dumps(result))
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
