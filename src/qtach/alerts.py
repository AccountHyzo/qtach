"""Low-battery alert logic, kept free of GUI code so it can be tested and reused."""
from __future__ import annotations


class LowBatteryAlerter:
    """Fires once per threshold on the way down; re-arms after charging past threshold + margin."""

    def __init__(self, thresholds=(20, 10), rearm_margin: int = 5) -> None:
        self.thresholds = sorted(set(thresholds), reverse=True)
        self.rearm_margin = rearm_margin
        self._fired: set[int] = set()

    def update(self, percent: int) -> int | None:
        """Return the lowest threshold newly crossed, or None."""
        self._fired = {t for t in self._fired if percent < t + self.rearm_margin}
        crossed = [t for t in self.thresholds if percent <= t and t not in self._fired]
        if not crossed:
            return None
        self._fired.update(crossed)
        return min(crossed)
