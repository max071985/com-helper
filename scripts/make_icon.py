"""Generate a clean, minimalistic multi-size Windows .ico for COM Board Diff."""

from __future__ import annotations

from pathlib import Path
from PIL import Image, ImageDraw


def make_icon(output_path: Path) -> None:
    """Render a 256x256 source icon and save multi-resolution .ico."""
    size = 256
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    # Rounded dark-slate/blue badge
    draw.rounded_rectangle(
        (16, 16, size - 16, size - 16),
        radius=48,
        fill="#1E293B",
        outline="#334155",
        width=4,
    )

    # Left pane (Known-Good)
    draw.rounded_rectangle(
        (44, 52, 118, 204),
        radius=12,
        fill="#FFFFFF",
    )
    # Right pane (Test Board)
    draw.rounded_rectangle(
        (138, 52, 212, 204),
        radius=12,
        fill="#FFFFFF",
    )

    # Matching log lines
    for y in (74, 102, 158, 182):
        draw.rounded_rectangle((56, y, 106, y + 10), radius=4, fill="#CBD5E1")
        draw.rounded_rectangle((150, y, 200, y + 10), radius=4, fill="#CBD5E1")

    # Highlighted diff line: green/blue on left, amber/red on right
    draw.rounded_rectangle((56, 128, 106, 142), radius=5, fill="#22C55E")
    draw.rounded_rectangle((150, 128, 200, 142), radius=5, fill="#EF4444")

    output_path.parent.mkdir(parents=True, exist_ok=True)
    img.save(
        output_path,
        format="ICO",
        sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )


if __name__ == "__main__":
    root = Path(__file__).resolve().parent.parent
    make_icon(root / "assets" / "app.ico")
