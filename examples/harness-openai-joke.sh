#!/usr/bin/env bash
# Run the wedow/harness agent framework via bashkit to generate a joke using OpenAI.
#
# Decision: install a local non-streaming OpenAI provider override in HARNESS_HOME.
# Harness auto-enables streaming when the provider advertises `--stream`, but the
# bashkit realfs mount used by this example does not support mkfifo for the FIFO
# dispatcher path yet.
#
# Decision: treat `error:` output as failure. The harness loop can print an error
# message while the surrounding bashkit invocation still exits 0, which hides
# breakage in CI unless this script checks the output explicitly.
#
# Decision: skip known OpenAI quota exhaustion errors. This example depends on
# external billing state in CI, so exhausted credits should not fail the repo.
#
# Decision: pin harness to a reviewed commit. CI injects secrets for this example,
# so never execute moving upstream HEAD.
#
# Decision: allow non-git HARNESS_DIR fixtures. Tests inject a minimal directory
# tree instead of a cloned repo, so only repin when HARNESS_DIR is a git checkout.
#
# Decision: patch the provider's request for GPT-6 on Chat Completions:
# `max_tokens` becomes `max_completion_tokens` (GPT-6 rejects `max_tokens`),
# and `reasoning_effort: "none"` is added (GPT-6 refuses function tools on
# Chat Completions with reasoning on). Upstream has no Responses provider,
# so the default is `gpt-6.1-terra`: `gpt-6.2-sol` rejects both tools with
# reasoning and `reasoning_effort: "none"` on Chat Completions. Upstream harness still sends `max_tokens`
# (checked at its HEAD, 2026-12); the patch fails loudly if it stops applying.
#
# Decision: install the provider override through a mktemp + rename path. The
# default work directory lives under /tmp, so never follow a pre-existing
# providers/openai symlink while writing or chmoding the override.
#
# Prerequisites:
#   - cargo build -p bashkit-cli --features realfs
#   - OPENAI_API_KEY set in environment
#   - optional: OPENAI_API_URL (chat-completions endpoint) and OPENAI_MODEL
#
# Usage:
#   bash examples/harness-openai-joke.sh
#   OPENAI_API_KEY=sk-... bash examples/harness-openai-joke.sh
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
BASHKIT="${BASHKIT:-$PROJECT_ROOT/target/debug/bashkit}"

# Build if binary doesn't exist
if [[ ! -x "$BASHKIT" ]]; then
  echo "Building bashkit CLI with realfs support..."
  cargo build -p bashkit-cli --features realfs --quiet
fi

HARNESS_DIR="${HARNESS_DIR:-/tmp/harness}"
WORK_DIR="${WORK_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/harness-work.XXXXXX")}"
HARNESS_HOME="${HARNESS_HOME:-${WORK_DIR}/.harness}"
HARNESS_REF="${HARNESS_REF:-fcfc0687daa7f28e2355a3ccdb6bafee2a4e8ddb}"

if [[ ! -d "${HARNESS_DIR}" ]]; then
  echo "Cloning harness at ${HARNESS_REF}..."
  git clone --filter=blob:none https://github.com/wedow/harness "${HARNESS_DIR}"
fi
if [[ -d "${HARNESS_DIR}/.git" ]]; then
  git -C "${HARNESS_DIR}" fetch --depth=1 origin "${HARNESS_REF}"
  git -C "${HARNESS_DIR}" checkout --detach "${HARNESS_REF}"
fi

mkdir -p "${HARNESS_HOME}/sessions" "${HARNESS_HOME}/providers"

# Patched copy of the upstream provider, kept outside providers/ so harness
# does not grep its `--stream` flag and pick the FIFO path.
mkdir -p "${HARNESS_HOME}/provider-src"
patched_provider="${HARNESS_HOME}/provider-src/openai"
patched_tmp="$(mktemp "${HARNESS_HOME}/provider-src/openai.XXXXXX")"
sed 's/{model: \$model, max_tokens: \$max_tokens,/{model: $model, max_completion_tokens: $max_tokens, reasoning_effort: "none",/' \
  "${HARNESS_DIR}/plugins/openai/providers/openai" > "${patched_tmp}"
if ! grep -q 'max_completion_tokens: \$max_tokens' "${patched_tmp}"; then
  echo "error: harness openai provider changed; max_tokens patch no longer applies" >&2
  exit 1
fi
chmod +x "${patched_tmp}"
mv -f -- "${patched_tmp}" "${patched_provider}"

provider_override="${HARNESS_HOME}/providers/openai"
provider_tmp="$(mktemp "${HARNESS_HOME}/providers/openai.XXXXXX")"
cat > "${provider_tmp}" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
exec /work/.harness/provider-src/openai "$@"
EOF
chmod +x "${provider_tmp}"
mv -f -- "${provider_tmp}" "${provider_override}"

: "${OPENAI_API_KEY:?OPENAI_API_KEY must be set}"
# Any OpenAI-compatible chat-completions endpoint works; CI uses OpenRouter.
OPENAI_API_URL="${OPENAI_API_URL:-https://api.openai.com/v1/chat/completions}"
HARNESS_MODEL="${OPENAI_MODEL:-gpt-6.1-terra}"

output_file="$(mktemp)"
trap 'rm -f "${output_file}"' EXIT

is_openai_quota_error() {
  grep -Eiq '^error: openai API error: .*(exceeded your current quota|billing details|insufficient_quota)' "${output_file}"
}

"$BASHKIT" \
  --http-allow-all \
  --mount-ro "${HARNESS_DIR}:/harness" \
  --mount-rw "${WORK_DIR}:/work" \
  --timeout 120 \
  -c '
export PATH="/harness/bin:${PATH}"
export HOME=/work
export HARNESS_HOME=/work/.harness
export HARNESS_ROOT=/harness
export HARNESS_PROVIDER=openai
export HARNESS_MODEL="'"${HARNESS_MODEL}"'"
export HARNESS_MAX_TURNS=3
export OPENAI_API_KEY="'"${OPENAI_API_KEY}"'"
export OPENAI_API_URL="'"${OPENAI_API_URL}"'"
hs "tell me a short joke"

# Other commands that work inside bashkit:
#   hs help            — show providers, tools, plugin dirs
#   hs session list    — list past sessions
' | tee "${output_file}"

status=${PIPESTATUS[0]}
if is_openai_quota_error; then
  echo "Skipping example: OpenAI credentials are out of quota."
  exit 0
fi

if (( status != 0 )); then
  exit "${status}"
fi

if grep -q '^error:' "${output_file}"; then
  exit 1
fi
