#!/usr/bin/python3 -I
"""Tests for edge_ppa.py: python3 -I myna-config-deb/test_edge_ppa.py"""

import importlib.util
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("edge_ppa", HERE / "edge_ppa.py")
edge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(edge)


def pub(n, series="resolute"):
    version = f"0.3.3+git{n}.abc-0ubuntu1~26.04~edge1"
    return (edge.commit_number(version), version, f"{series}-{n}")


class EdgeTest(unittest.TestCase):
    def test_commit_number(self):
        self.assertEqual(edge.commit_number("0.3.3+git2002.c23ec8a24-0ubuntu1~26.04~edge1"), 2002)
        self.assertIsNone(edge.commit_number("0.3.3-0ubuntu1~ppa1"))

    def test_the_newest_commits_stay_on_every_series(self):
        pubs = [pub(n, s) for n in (1968, 1970, 2001, 2002) for s in ("noble", "resolute")]
        doomed = edge.superseded(pubs, keep=2)
        self.assertEqual({n for n, _, _ in doomed}, {1968, 1970})
        self.assertEqual(len(doomed), 4)

    def test_a_release_version_is_never_deleted(self):
        pubs = [(None, "0.3.3-0ubuntu1~ppa1", "x"), pub(1), pub(2)]
        doomed = edge.superseded(pubs, keep=1)
        self.assertEqual([p[0] for p in doomed], [1])

    def test_nothing_to_delete_under_the_keep_count(self):
        self.assertEqual(edge.superseded([pub(5), pub(6)], keep=3), [])

    def test_a_superseded_publication_is_held_and_pruned(self):
        class Pub:
            def __init__(self, n, status):
                self.source_package_version = f"0.3.3+git{n}.abc-0ubuntu1~26.04~edge1"
                self.status = status

        class Archive:
            pubs = [Pub(10, "Superseded"), Pub(11, "Superseded"), Pub(12, "Published")]

            def getPublishedSources(self, source_name, status):
                return [p for p in self.pubs if p.status == status]

        found = edge.held(Archive())
        self.assertEqual(len(found), 3)
        doomed = edge.superseded(found, keep=1)
        self.assertEqual(sorted(n for n, _, _ in doomed), [10, 11])

    def test_the_last_working_build_survives_rejected_uploads(self):
        class Pub:
            def __init__(self, n, status, series="noble"):
                self.source_package_version = f"0.3.3+git{n}.abc-0ubuntu1~24.04~edge1"
                self.status = status
                self.distro_series_link = f"https://api.launchpad.net/devel/ubuntu/{series}"

        class Archive:
            pubs = [
                Pub(5, "Published"),
                Pub(6, "Superseded"),
                Pub(7, "Pending"),
                Pub(8, "Pending"),
                Pub(9, "Pending"),
                Pub(3, "Superseded"),
            ]

            def getPublishedSources(self, source_name, status):
                return [p for p in self.pubs if p.status == status]

        doomed = edge.prunable(edge.held(Archive()), keep=3)
        self.assertNotIn(5, [n for n, _, _ in doomed])
        self.assertEqual(sorted(n for n, _, _ in doomed), [3, 6])

    def test_the_newest_of_a_series_is_kept_even_when_superseded(self):
        class Pub:
            def __init__(self, n, series):
                self.source_package_version = f"0.3.3+git{n}.abc-0ubuntu1~edge1"
                self.status = "Superseded"
                self.distro_series_link = f"https://api.launchpad.net/devel/ubuntu/{series}"

        found = [(n, f"v{n}", Pub(n, s)) for n, s in [(1, "noble"), (2, "noble"), (9, "resolute")]]
        doomed = edge.prunable(found, keep=1)
        self.assertEqual(sorted(n for n, _, _ in doomed), [1])

    def test_superseded_binaries_are_pruned_per_series_and_arch(self):
        class Bin:
            status = "Superseded"

            def __init__(self, n, series, arch, name="myna-config"):
                self.binary_package_name = name
                self.binary_package_version = f"0.3.3+git{n}.abc-0ubuntu1~24.04~edge1"
                self.distro_arch_series_link = (
                    f"https://api.launchpad.net/devel/ubuntu/{series}/{arch}"
                )

        class Archive:
            pubs = [Bin(n, "noble", a) for n in (1, 2, 3, 4) for a in ("amd64", "arm64")] + [
                Bin(1, "noble", "amd64", "myna-config-dbgsym")
            ]

            def getPublishedBinaries(self, status):
                assert status == "Superseded"
                return self.pubs

        found = edge.held_binaries(Archive())
        self.assertEqual(len(found), 8)
        self.assertEqual({edge.series_of(p) for _, _, p in found}, {"noble"})
        doomed = edge.prunable(found, keep=2)
        self.assertEqual(sorted({n for n, _, _ in doomed}), [1, 2])
        self.assertEqual(len(doomed), 4)

    def test_the_failure_says_what_launchpad_does_with_a_rejected_upload(self):
        class Archive:
            authorized_size = 8192

            def getPublishedBinaries(self, status):
                return [1, 2, 3]

        text = edge.why(Archive())
        self.assertIn("8192 MiB quota", text)
        self.assertIn("3 Superseded binary publications", text)
        self.assertIn("mailed to the signer", text)

    def test_missing_uploads(self):
        wanted = [("noble", "v1"), ("resolute", "v1")]
        self.assertEqual(edge.missing(wanted, {("noble", "v1")}), [("resolute", "v1")])
        self.assertEqual(edge.missing(wanted, set(wanted)), [])

    def test_the_uploaded_file(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "uploaded"
            p.write_text("noble 1.0~edge1\n\nresolute 1.0~edge1\n")
            self.assertEqual(
                edge.read_uploaded(p), [("noble", "1.0~edge1"), ("resolute", "1.0~edge1")]
            )


if __name__ == "__main__":
    unittest.main()
