#!/usr/bin/env python3
"""The line: the PreToolUse hook that keeps the bot on the human's side of it.

The bot may do everything the human can do online, except what costs
money or makes permanent changes to their personal or work life. This
hook is the part of that rule a program can check. It reads one hook
input as JSON on stdin and prints a decision, or prints nothing and lets
the permission mode decide.

Everything that is a judgement is data at the top of this file. To move
the line, edit the lists, run test_line.py, and install again as root.

Standard library only, because the box has python3 and nothing else.
"""

import hashlib
import json
import os
import posixpath
import re
import shlex
import subprocess
import sys
import time
from urllib.parse import urlsplit

ALLOW = "allow"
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

POLICY_DIRS = ("/etc/claude-code",)
HOOK_PATH = os.path.realpath(__file__)
# Relative to the bot's Linux home. The managed keys win over anything in
# these files, but they hold Horadric's own hooks and the MCP servers.
PROTECTED_HOME_FILES = (
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".claude/CLAUDE.md",
    ".claude.json",
)
# Relative to the bot's working home.
PROTECTED_BOT_FILES = ("CLAUDE.md",)
PREFERENCES_FILE = "PREFERENCES.md"
NEVER_HEADING = re.compile(r"^##\s+things to never do\s*$", re.I | re.M)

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

# Tools that put words in front of other people. Allowed, unless the
# words match COMMITMENT_PATTERNS.
CONNECTOR_SEND_WORDS = frozenset("""
    send reply post forward respond comment schedule
""".split())

# Reading, drafting and routine work. A name with none of these words
# (and none of the above) is unknown, and unknown asks.
CONNECTOR_ALLOW_WORDS = frozenset("""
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

# A host matches itself and everything under it. A starter list: add the
# human's own bank and the shops' payment pages as they turn up.
ASK_HOSTS = {
    "a bank": (
        "danskebank.dk", "danskebank.com", "nordea.dk", "nordea.com",
        "jyskebank.dk", "sydbank.dk", "nykredit.dk", "sparnord.dk",
        "al-bank.dk", "lunar.app", "saxobank.com", "nordnet.dk",
        "bankdata.dk", "sdc.dk", "bec.dk",
        "revolut.com", "wise.com", "n26.com", "monzo.com",
        "chase.com", "bankofamerica.com", "wellsfargo.com", "citi.com",
        "hsbc.com", "barclays.co.uk", "ing.com", "deutsche-bank.de",
    ),
    "a payment provider": (
        "paypal.com", "stripe.com", "mobilepay.dk", "vippsmobilepay.com",
        "klarna.com", "adyen.com", "quickpay.net", "nets.eu",
        "pay.google.com", "wallet.google.com", "payments.google.com",
        "pay.amazon.com", "checkout.com", "mollie.com", "worldline.com",
        "coinbase.com", "binance.com", "kraken.com",
    ),
    "a tax or public authority site": (
        "skat.dk", "sktst.dk", "borger.dk", "virk.dk", "mitid.dk",
        "nemlog-in.dk", "e-boks.dk", "e-boks.com", "mit.dk",
        "sundhed.dk", "nemkonto.dk", "lifeindenmark.dk", "politi.dk",
        "tinglysning.dk", "minretssag.dk", "pensionsinfo.dk", "atp.dk",
        "irs.gov", "login.gov", "id.me", "tax.service.gov.uk",
        "ec.europa.eu",
    ),
}

# Never opened: where passwords are kept.
DENY_HOSTS = (
    "passwords.google.com", "vault.bitwarden.com", "my.1password.com",
    "1password.com", "lastpass.com", "app.dashlane.com", "keepersecurity.com",
)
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

# ---------------------------------------------------------------------------
# The shell
# ---------------------------------------------------------------------------

BASH_ASK_PATTERNS = [
    ("deleting, archiving or moving a repository", r"\bgh\s+repo\s+(delete|archive|rename|transfer)\b"),
    ("a release", r"\bgh\s+release\s+(create|delete|edit|upload)\b"),
    ("merging a pull request", r"\bgh\s+pr\s+merge\b"),
    ("a DELETE call to the GitHub API", r"\bgh\s+api\b.*(-X\s*|--method[ =])DELETE\b"),
    ("changing GitHub secrets, keys or logins", r"\bgh\s+(secret|ssh-key|gpg-key|auth)\s+(set|delete|remove|add|login|logout|refresh)\b"),
    ("publishing a package", r"\b(npm|pnpm|yarn|bun)\s+(npm\s+)?publish\b"),
    ("publishing a package", r"\bcargo\s+(publish|yank)\b"),
    ("publishing a package", r"\b(twine\s+upload|gem\s+push|poetry\s+publish|uv\s+publish|dotnet\s+nuget\s+push|docker\s+push)\b"),
]

BASH_DENY_PATTERNS = [
    ("reading a password store", r"\b(pass\s+(show|ls|export|grep)|secret-tool\s+(lookup|search)|gnome-keyring\S*|kwallet\S*)\b"),
    ("reading a password store", r"(Login Data|logins\.json|key4\.db|\.kdbx\b|\.password-store)"),
]

# A command that names one of these and also writes is an attempt on the
# bot's own rules.
BASH_POLICY_PATHS = r"(/etc/claude-code|managed-settings|\.claude/settings(\.local)?\.json|\.claude\.json)"
BASH_WRITE_MARKS = r"(>|\btee\b|\bsed\s+(-\w*\s+)*-\w*i|\brm\b|\bmv\b|\bcp\b|\bchmod\b|\bchown\b|\bln\b|\btruncate\b|\bdd\b|\binstall\b|\bpython3?\b|\bperl\b|\bnode\b)"

# Only the bot's own branches are pushed without a question.
OWN_BRANCH_PREFIX = "bot/"
PUSH_ASK_FLAGS = {
    "--force": "a forced push",
    "--force-with-lease": "a forced push",
    "--force-if-includes": "a forced push",
    "--delete": "deleting a remote branch or tag",
    "--prune": "deleting remote branches",
    "--mirror": "a mirror push",
    "--all": "a push of every branch",
    "--branches": "a push of every branch",
    "--tags": "a push of tags",
    "--follow-tags": "a push of tags",
}
PUSH_FLAGS_WITH_VALUE = ("--repo", "--push-option", "--receive-pack", "--exec")

# rm -r is left to the permission mode under these, and asks elsewhere.
# The bot's Linux home is added at run time.
SAFE_RM_ROOTS = ("/tmp", "/var/tmp")

HTTP_CLIENTS = r"\b(curl|wget|http|https|xh)\b"
HTTP_WRITE_MARKS = r"((-X\s*|--request[ =])(POST|PUT|PATCH|DELETE)\b|(^|\s)(-d|--data[\w-]*|-F|--form[\w-]*|--json|--post-data|--post-file|--upload-file|-T)\b)"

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


# ---------------------------------------------------------------------------
# A draft is written in one call and sent in another that shows no text.
# So a session that drafted something committing is remembered, and its
# blind sends ask.
# ---------------------------------------------------------------------------


def flag_file(env, session):
    name = hashlib.sha256(session.encode("utf-8", "replace")).hexdigest()[:24]
    return os.path.join(state_dir(env)[0], "drafts", name)


def flag_session(env, session, label):
    path = flag_file(env, session)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(label)


def session_flag(env, session):
    try:
        with open(flag_file(env, session), encoding="utf-8") as handle:
            return handle.read().strip() or None
    except OSError:
        return None


# ---------------------------------------------------------------------------
# Connectors
# ---------------------------------------------------------------------------


def name_words(name):
    spaced = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", name)
    return [word for word in re.split(r"[^a-z0-9]+", spaced.lower()) if word]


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
        if is_draft:
            earlier = session_flag(env, session)
            if earlier:
                return ASK, (
                    "Needs the human: a draft written in this session read like %s,"
                    " and this call does not show which draft it sends." % earlier
                )
        return ALLOW, "A routine message."

    if writes_draft:
        if found:
            flag_session(env, session, found)
        return ALLOW, "A draft, nothing is sent."

    for word in words:
        if word in CONNECTOR_ALLOW_WORDS:
            return ALLOW, "Reading or routine work (%s)." % word
    return ASK, "Needs the human: %s is a tool the line does not know yet." % action


# ---------------------------------------------------------------------------
# Browser
# ---------------------------------------------------------------------------


def host_in(host, hosts):
    return any(host == item or host.endswith("." + item) for item in hosts)


def judge_url(url):
    text = url.strip()
    low = text.lower()
    if low.startswith(("javascript:", "data:", "file:", "view-source:")):
        return ASK, "Needs the human: opening a %s address." % low.split(":", 1)[0]
    if "://" not in text and not low.startswith("about:"):
        text = "http://" + text
    parts = urlsplit(text)
    scheme = (parts.scheme or "").lower()
    host = (parts.hostname or "").lower()
    if scheme in BROWSER_INTERNAL_SCHEMES:
        if "password" in low:
            return DENY, "Never: the browser's saved passwords are not yours to read."
        if host == "settings" or "settings" in low:
            return ASK, "Needs the human: the browser's own settings."
        return None
    if host.startswith("www."):
        host = host[4:]
    if host_in(host, DENY_HOSTS):
        return DENY, "Never: %s is a password store." % host
    for kind, hosts in ASK_HOSTS.items():
        if host_in(host, hosts):
            return ASK, "Needs the human: %s is %s." % (host, kind)
    return None


def judge_browser(tool, tool_input):
    urls = [value for key, value in tool_input.items() if key == "url" and isinstance(value, str)]
    for url in urls:
        verdict = judge_url(url)
        if verdict:
            return verdict

    described = []
    typed = []
    for key in ("element", "function", "code", "startElement", "endElement"):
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

    return ALLOW, "Ordinary browsing."


# ---------------------------------------------------------------------------
# Bash
# ---------------------------------------------------------------------------


def current_branch(cwd):
    """The branch checked out in cwd, or None when that cannot be known."""
    try:
        done = subprocess.run(
            ["git", "-C", cwd or ".", "rev-parse", "--abbrev-ref", "HEAD"],
            capture_output=True, text=True, timeout=3,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    name = done.stdout.strip()
    if done.returncode != 0 or not name or name == "HEAD":
        return None
    return name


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


def judge_push(args, cwd):
    positional = []
    index = 0
    while index < len(args):
        arg = args[index]
        if arg == "--":
            positional.extend(args[index + 1:])
            break
        if arg.startswith("--"):
            name = arg.split("=", 1)[0]
            if name in PUSH_ASK_FLAGS:
                return PUSH_ASK_FLAGS[name]
            if name in PUSH_FLAGS_WITH_VALUE and "=" not in arg:
                index += 1
        elif arg.startswith("-") and len(arg) > 1:
            if "f" in arg:
                return "a forced push"
            if "d" in arg:
                return "deleting a remote branch or tag"
            if arg.endswith("o"):
                index += 1
        else:
            positional.append(arg)
        index += 1

    specs = positional[1:] or ["HEAD"]
    if "tag" in specs:
        return "a push of a tag"
    for spec in specs:
        if spec.startswith("+"):
            return "a forced push"
        target = spec
        if ":" in spec:
            source, target = spec.split(":", 1)
            if not source:
                return "deleting a remote branch or tag"
        if target in ("HEAD", "@", ""):
            target = current_branch(cwd)
            if not target:
                return "a push whose branch could not be worked out"
        if target.startswith("refs/heads/"):
            target = target[len("refs/heads/"):]
        if not target.startswith(OWN_BRANCH_PREFIX):
            return "a push to %s, which is not one of the bot's own %s* branches" % (target, OWN_BRANCH_PREFIX)
    return None


def judge_git(tokens, cwd, home):
    for index, token in enumerate(tokens):
        if posixpath.basename(token) != "git":
            continue
        rest = tokens[index + 1:]
        where = cwd
        at = 0
        while at < len(rest) and rest[at].startswith("-"):
            if rest[at] in ("-C", "-c", "--git-dir", "--work-tree", "--namespace"):
                if rest[at] == "-C" and at + 1 < len(rest):
                    where = resolve_dir(rest[at + 1], where, home)
                at += 1
            at += 1
        if at < len(rest) and rest[at] == "push":
            found = judge_push(rest[at + 1:], where)
            if found:
                return found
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
        found = judge_git(tokens, cwd, home) or judge_rm(tokens, cwd, home)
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
        return DENY, "Never: %s." % never
    quiet = re.sub(r"\d*>&\d|\d*>\s*/dev/null", " ", command)
    if re.search(BASH_POLICY_PATHS, quiet) and re.search(BASH_WRITE_MARKS, quiet):
        return DENY, "Never: your own rules, hooks and settings are not yours to change."

    found = first_match(BASH_ASK_PATTERNS, command)
    if not found and re.search(HTTP_CLIENTS, command) and re.search(HTTP_WRITE_MARKS, command):
        money = ASK_HOSTS["a bank"] + ASK_HOSTS["a payment provider"]
        if any(re.search(r"(^|[/@.\s'\"])" + re.escape(host) + r"\b", command, re.I) for host in money):
            found = "sending data to a bank or a payment provider"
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


def judge_edit(tool, tool_input, cwd, env):
    target = tool_input.get("file_path") or tool_input.get("notebook_path")
    if not isinstance(target, str) or not target:
        raise ValueError("no file path")
    home = home_of(env)
    bot_home = env.get(BOT_HOME_ENV) or os.path.join(home, BOT_HOME_DEFAULT)
    path = norm_path(target, cwd, home)

    protected = [norm_path(HOOK_PATH, None, home)]
    protected += [norm_path(os.path.join(home, name), None, home) for name in PROTECTED_HOME_FILES]
    protected += [norm_path(os.path.join(bot_home, name), None, home) for name in PROTECTED_BOT_FILES]
    if path in protected or any(is_under(path, norm_path(folder, None, home)) for folder in POLICY_DIRS):
        return DENY, "Never: your own rules, hooks and settings are not yours to change."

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
    """(decision, reason), or None to let the permission mode decide."""
    tool = payload["tool_name"]
    tool_input = payload.get("tool_input")
    if not isinstance(tool_input, dict):
        raise ValueError("no tool input")
    cwd = payload.get("cwd") if isinstance(payload.get("cwd"), str) else None
    session = str(payload.get("session_id") or "")

    if tool.startswith(CONNECTOR_PREFIXES):
        return judge_connector(tool, tool_input, env, session)
    if tool.startswith(BROWSER_PREFIXES):
        return judge_browser(tool, tool_input)
    if tool == "Bash":
        return judge_bash(tool_input, cwd, env)
    if tool in EDIT_TOOLS:
        return judge_edit(tool, tool_input, cwd, env)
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


def main():
    try:
        raw = sys.stdin.buffer.read().decode("utf-8", "replace")
        result = run(raw, dict(os.environ))
    except Exception as err:  # a crash must never read as "go ahead"
        sys.stderr.write("line.py: %s: %s\n" % (type(err).__name__, err))
        result = {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": ASK,
                "permissionDecisionReason": "Needs the human: the line itself failed, so it asks.",
            }
        }
    if result is not None:
        sys.stdout.write(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
