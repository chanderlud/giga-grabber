#!/usr/bin/env python3
"""Render a star history chart as SVG using only the Python standard library."""
import json, os, sys, urllib.request
from bisect import bisect_right
from datetime import datetime, timezone

REPO = os.environ.get("GITHUB_REPOSITORY", "chanderlud/giga-grabber")
TOKEN = os.environ.get("GITHUB_TOKEN", "")
OUT_DIR = sys.argv[1] if len(sys.argv) > 1 else ".github/star-history"
W, H, PAD_L, PAD_R, PAD_T, PAD_B = 800, 400, 60, 30, 30, 50
SAMPLES = 40

THEMES = {
    "light": {"fg": "#1f2328", "muted": "#59636e", "grid": "#d1d9e0", "line": "#e3b341", "fill": "#e3b34133"},
    "dark":  {"fg": "#f0f6fc", "muted": "#9198a1", "grid": "#3d444d", "line": "#e3b341", "fill": "#e3b34133"},
}

def fetch_star_dates():
    stars, page = [], 1
    while True:
        req = urllib.request.Request(
            f"https://api.github.com/repos/{REPO}/stargazers?per_page=100&page={page}",
            headers={"Accept": "application/vnd.github.star+json",
                     **({"Authorization": f"Bearer {TOKEN}"} if TOKEN else {})})
        with urllib.request.urlopen(req) as resp:
            batch = json.load(resp)
        if not batch:
            return sorted(datetime.fromisoformat(s["starred_at"].replace("Z", "+00:00")) for s in stars)
        stars += batch
        page += 1

def nice_step(maximum, ticks=5):
    raw = max(maximum / ticks, 1)
    mag = 10 ** (len(str(int(raw))) - 1)
    return next(m * mag for m in (1, 2, 5, 10) if m * mag >= raw)

def monotone_path(pts):
    """Cubic Bezier path through pts that never overshoots (Fritsch-Carlson)."""
    n = len(pts)
    dx = [pts[i + 1][0] - pts[i][0] for i in range(n - 1)]
    m = [(pts[i + 1][1] - pts[i][1]) / dx[i] for i in range(n - 1)]
    t = [m[0]] + [0 if m[i - 1] * m[i] <= 0 else 3 * (dx[i - 1] + dx[i]) /
                  ((2 * dx[i] + dx[i - 1]) / m[i - 1] + (dx[i] + 2 * dx[i - 1]) / m[i])
                  for i in range(1, n - 1)] + [m[-1]]
    d = f"M{pts[0][0]:.1f},{pts[0][1]:.1f}"
    for i in range(n - 1):
        (x0, y0), (x1, y1), h = pts[i], pts[i + 1], dx[i] / 3
        d += f" C{x0 + h:.1f},{y0 + t[i] * h:.1f} {x1 - h:.1f},{y1 - t[i + 1] * h:.1f} {x1:.1f},{y1:.1f}"
    return d

def render(dates, t):
    # Ending at the latest star keeps the SVG unchanged until the star count changes.
    t0, t1 = dates[0], dates[-1]
    span = (t1 - t0).total_seconds() or 1
    step = nice_step(len(dates))
    ymax = -(-len(dates) // step) * step
    pw, ph = W - PAD_L - PAD_R, H - PAD_T - PAD_B
    x = lambda d: PAD_L + (d - t0).total_seconds() / span * pw
    y = lambda n: PAD_T + ph - n / ymax * ph

    stamps = [d.timestamp() for d in dates]
    pts = []
    for k in range(SAMPLES + 1):
        ts = t0.timestamp() + span * k / SAMPLES
        pts.append((PAD_L + pw * k / SAMPLES, y(bisect_right(stamps, ts))))
    line = monotone_path(pts)
    area = f"{line} L{x(t1):.1f},{y(0):.1f} L{PAD_L},{y(0):.1f} Z"

    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" '
           f'font-family="-apple-system,BlinkMacSystemFont,Segoe UI,Helvetica,Arial,sans-serif" font-size="12">']
    for n in range(0, ymax + 1, step):
        out.append(f'<line x1="{PAD_L}" x2="{W - PAD_R}" y1="{y(n):.1f}" y2="{y(n):.1f}" stroke="{t["grid"]}"/>')
        out.append(f'<text x="{PAD_L - 8}" y="{y(n) + 4:.1f}" text-anchor="end" fill="{t["muted"]}">{n}</text>')
    for year in range(t0.year, t1.year + 1):
        for month in (1, 7):
            d = datetime(year, month, 1, tzinfo=timezone.utc)
            if t0 <= d <= t1:
                out.append(f'<line x1="{x(d):.1f}" x2="{x(d):.1f}" y1="{PAD_T}" y2="{y(0):.1f}" stroke="{t["grid"]}" stroke-dasharray="3 3"/>')
                out.append(f'<text x="{x(d):.1f}" y="{H - PAD_B + 20}" text-anchor="middle" fill="{t["muted"]}">{d:%b %Y}</text>')
    out.append(f'<path d="{area}" fill="{t["fill"]}"/>')
    out.append(f'<path d="{line}" fill="none" stroke="{t["line"]}" stroke-width="2.5" stroke-linecap="round"/>')
    out.append(f'<text x="{W - PAD_R}" y="{PAD_T - 10}" text-anchor="end" fill="{t["fg"]}" font-weight="600">{len(dates)} stars</text>')
    out.append("</svg>")
    return "\n".join(out)

if __name__ == "__main__":
    dates = fetch_star_dates()
    os.makedirs(OUT_DIR, exist_ok=True)
    for name, theme in THEMES.items():
        with open(os.path.join(OUT_DIR, f"star-history-{name}.svg"), "w") as f:
            f.write(render(dates, theme))
    print(f"{len(dates)} stars rendered to {OUT_DIR}")

