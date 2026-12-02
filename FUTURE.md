# Possible future features

Ideas worked out far enough to build, but not scheduled. Each says what it is, how it
would work, and what has to be decided first.

---

## Signing in with a ChatGPT or GitHub Copilot subscription

Use a subscription you already pay for instead of an API key.

**What this is (and isn't).** It isn't a login to MAGE: MAGE has no accounts and
needs none. It's MAGE signing in to *your* ChatGPT or Copilot account, the way a
desktop app's "Sign in with Google" button works:

1. You click "Sign in with ChatGPT" (or Copilot) in the Providers dialog, or run
   `mage providers login <id>`.
2. Your browser opens the provider's own login page; you approve.
3. The provider hands MAGE a token, which MAGE keeps in the same private
   credentials file as API keys and sends instead of a key. There's no MAGE server
   in the middle.

**The client id question.** The login page needs to know which program is asking: an
app registration, or "client id", sent with the request. It decides what the approval
page shows ("Codex wants access…" or "MAGE wants access…"), and the provider uses it
to allow or block the program.
- **ChatGPT:** as far as we know, OpenAI only accepts its own apps for subscription
  sign-in, so MAGE would send the Codex CLI's public client id, as opencode and hermes
  do. Unofficial: OpenAI could block it.
- **Copilot:** anyone can register a GitHub OAuth app for free, but it's unclear
  whether GitHub lets a new app use Copilot. Try MAGE's own registration first; the
  fallback is a public editor client id. Also unofficial.

### ChatGPT Plus / Pro (through the Codex backend)

- **Sign-in:** OAuth with PKCE against `auth.openai.com`, the browser redirecting back
  to `http://localhost:1455/auth/callback` (with a fallback port when it's taken); and
  the device-code flow for machines without a browser. Keep the access token, refresh
  token and account id; refresh shortly before expiry, and once on a 401.
- **Requests:** MAGE's Responses API adapter, pointed at
  `https://chatgpt.com/backend-api/codex/responses`, with the `chatgpt-account-id` and
  `originator` headers. Differences from the API:
  - no `max_output_tokens` (the backend refuses it);
  - context caps per model (about 272k tokens on most);
  - models from the subscription's list;
  - no per-token prices: cost shows as included in the plan.
- **Sign-out** removes the tokens.

### GitHub Copilot (including GitHub Enterprise)

- **Sign-in:** GitHub's device flow: the dialog shows a code, the browser opens
  `github.com/login/device` (or the Enterprise host), and MAGE polls until it's
  approved. Then a short-lived Copilot token from
  `api.github.com/copilot_internal/v2/token`, refreshed every few minutes as it
  expires. Check access first (`/copilot_internal/user`): signing in can succeed
  without a Copilot seat.
- **Requests:** `api.githubcopilot.com` chat completions, or `/responses` for GPT-5
  models, with the editor and integration headers Copilot requires, and
  `x-initiator: agent` on requests the agent makes on its own (so they don't count as
  the user's premium requests).
- **Models** from Copilot's `/models`; Claude and Gemini models there get their
  family's usual tuning.

### Build features

Both reach the internet, so they're behind the `cloud` feature; both services are US
based, so no region feature is needed.

### Done when

- Each sign-in works against the mock provider (taught the token endpoints and
  device flow).
- A token refresh in the middle of a session is invisible.
- Sign-out removes the tokens.
- `TESTING.md` lists the live checks (they need real subscriptions).
