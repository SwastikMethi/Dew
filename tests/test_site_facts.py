"""Dew source and support links must work before the first signed release."""

from pathlib import Path
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "docs"
REPO = "https://github.com/SwastikMethi/Dew"
GUIDE = "clients/windows/README.md#terra-bar-with-local-speech"


def test_dew_pages_point_to_source_and_support():
    for page in [SITE / "index.html", SITE / "404.html", SITE / "llms.txt", *SITE.glob("*/index.html")]:
        text = page.read_text(encoding="utf-8")
        assert f"{REPO}/blob/main/{GUIDE}" in text, page
        assert f"{REPO}/issues" in text, page
        assert "/releases/" not in text and "install.sh" not in text, page
        if page.parent != SITE:
            assert 'content="noindex"' in text and "Freefall archive" in text, page


def test_readme_links_to_the_reveal_and_windows_guide():
    text = (ROOT / "README.md").read_text(encoding="utf-8")
    assert text.startswith("# Dew\n\n![") and "](assets/dew-reveal.gif)" in text.splitlines()[2]
    assert (ROOT / "assets/dew-reveal.gif").is_file()
    assert GUIDE in text and f"{REPO}/issues" in text
    assert "### Terra bar with local speech" in (ROOT / "clients/windows/README.md").read_text(encoding="utf-8")
    assert "Freefall" in text and "(LICENSE)" in text


def test_msi_links_to_dew():
    tree = ElementTree.parse(ROOT / "clients/windows/packaging/Freefall.wxs")
    assert tree.find(".//{*}Property[@Id='ARPURLINFOABOUT']").get("Value") == REPO
    assert tree.find(".//{*}Property[@Id='ARPHELPLINK']").get("Value") == f"{REPO}/issues"
