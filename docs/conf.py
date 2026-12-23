"""Sphinx configuration for the Charms documentation site."""

project = "Charms"
copyright = "2026, Charms contributors"
author = "Charms contributors"

extensions = ["myst_parser"]
source_suffix = {".md": "markdown"}
# V1_*.md are internal release-planning notes; they stay in the repository and are not published.
exclude_patterns = ["_build", "requirements.txt", "V1_*.md"]

myst_enable_extensions = ["colon_fence"]
# Heading anchors, so links like STORAGE.md#crash-tests resolve.
myst_heading_anchors = 3

html_theme = "pydata_sphinx_theme"
html_theme_options = {
    "github_url": "https://github.com/DonyNurArifR/charms",
    "navbar_end": ["theme-switcher", "navbar-icon-links"],
    "show_prev_next": True,
}
