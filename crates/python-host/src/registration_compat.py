"""Temporary registration boundary and session-local replay ownership.

Remove this unit and its bootstrap together when the native SDK replaces it.
Replay uses the host's real registrars, but never publishes a second activation.
"""
import re
from contextlib import contextmanager

_REGISTRAR_NAME = re.compile(r"register_[a-z0-9_]{1,48}")
_UNSUPPORTED_REGISTRATIONS = {
    "register_model_provider": "model_provider",
    "register_model": "model_provider",
    "register_terminal_provider": "terminal_provider",
    "register_terminal": "terminal_provider",
    "register_browser_provider": "browser_provider",
    "register_browser": "browser_provider",
    "register_secret_provider": "secret_store",
    "register_secrets": "secret_store",
    "register_cron_provider": "cron",
    "register_delegation_provider": "delegation",
    "register_desktop": "desktop",
    "register_desktop_pane": "desktop",
}


class RegistrationBoundary:
    """Real registrar methods win normal lookup; a missing method never promises support."""

    # Diagnostic state exists only inside _refusal_diagnostics(), which one activation opens around
    # its register() call: the latest refusal with a validated registrar name, as (the exception this
    # boundary raised, an exact-str registrar name). The note names a registrar only for that very
    # exception object, so an exception that a plugin builds never causes a note. The scope clears the
    # record on every exit, because the exception's traceback holds the registration frames and the
    # plugin objects in them. Replay contexts and later lookups record nothing. A plugin runs with the
    # host's privilege and can write this state, so the note is not a security boundary.
    _diagnosing = False
    _refusal = None

    def __getattr__(self, name):
        error = AttributeError(f"PluginHost.{name} is unavailable")
        if name.startswith("register_"):
            class_name = _UNSUPPORTED_REGISTRATIONS.get(name)
            self._unsupported.add(f"class:{class_name}" if class_name is not None else name)
            match = _REGISTRAR_NAME.fullmatch(name)
            if match and self._diagnosing:
                self._refusal = (error, match.group(0))
        raise error

    @contextmanager
    def _refusal_diagnostics(self):
        """Record refusals for one activation only; release the record on every exit."""
        self._diagnosing = True
        try:
            yield
        finally:
            self._diagnosing = False
            self._refusal = None

    def _registrar_note(self, exc):
        """Name the registrar only for this activation's recorded exception, never for another."""
        refusal = self._refusal
        if refusal is not None and exc is refusal[0]:
            return f" (unsupported registrar {refusal[1]})"
        return ""


class ProviderReplay:
    """Own real, unpublished registrations for one provider's session.

    A replay handle can be inspected or disposed without changing the activation
    that serves process-level callbacks. Session shutdown retires these handles;
    replay unload callbacks are registrations only, never a second plugin unload.
    """

    def __init__(self, host):
        self._context = type(host)(host.plugin_id, host._compat, None, host._host_version)
        self.plugin_id = host.plugin_id
        self.get_config = host.get_config
        self.contract = self._context.contract
        if hasattr(host, "llm"):
            self.llm = host.llm

    @property
    def provider(self):
        return self._context._provider

    def __getattr__(self, name):
        if name.startswith("register_") or name == "on_unload":
            return getattr(self._context, name)
        raise AttributeError(name)

    def close(self):
        context = self._context
        if context._closed:
            return
        context._closed = True
        errors = []
        for registration in reversed(context._registrations):
            try:
                registration.dispose()
            except Exception as exc:
                errors.append(type(exc).__name__)
        context._registrations.clear()
        if errors:
            raise RuntimeError("Replay registration cleanup failed: " + ", ".join(errors))
