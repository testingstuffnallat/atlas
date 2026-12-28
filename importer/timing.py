"""Duration formatting for the copyable import log."""


def format_elapsed(seconds):
    """Elapsed clock for log prefixes: 00:03:24 (hours may exceed 99)."""
    total = max(0, int(seconds))
    return f"{total // 3600:02d}:{total % 3600 // 60:02d}:{total % 60:02d}"


def format_duration(seconds):
    """Human duration: 0.4s, 12s, 3m 12s, 1h 04m."""
    seconds = max(0.0, float(seconds))
    if seconds < 10:
        return f"{seconds:.1f}s"
    if seconds < 60:
        return f"{seconds:.0f}s"
    if seconds < 3600:
        return f"{int(seconds // 60)}m {int(seconds % 60):02d}s"
    return f"{int(seconds // 3600)}h {int(seconds % 3600 // 60):02d}m"
