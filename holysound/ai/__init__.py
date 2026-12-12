"""AI provider abstraction, conversational assistant, and multi-agent Expert Mode."""

from holysound.ai.assistant import Conversation, ReplyFeed, build_session_notes
from holysound.ai.expert import run_expert_mode
from holysound.ai.providers import (
    DemoRuleProvider,
    LLMProvider,
    ProviderError,
    ProviderSetupError,
    provider_from_env,
)

__all__ = [
    "Conversation",
    "DemoRuleProvider",
    "LLMProvider",
    "ProviderError",
    "ProviderSetupError",
    "ReplyFeed",
    "build_session_notes",
    "provider_from_env",
    "run_expert_mode",
]
