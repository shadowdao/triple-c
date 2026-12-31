"""Tests of the ear of call-echo, by which the sound of a call is measured: what is missing, and
what silence took the place of, has to be seen.

  python3 -I web/calls/tests/test_echo.py
"""

import array
import importlib.machinery
import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
PLACE = str(Path(__file__).resolve().parents[2] / "e2e/calls/call-echo")
loader = importlib.machinery.SourceFileLoader("call_echo", PLACE)
echo = importlib.util.module_from_spec(importlib.util.spec_from_loader("call_echo", loader))
loader.exec_module(echo)

PIECE, SECOND = 960, 48000


def heard(change):
    """The breaks, the silence and the shift of the clicks, in samples."""
    sound = echo.signal() * 3
    change(sound)
    said = []
    echo.say = lambda **what: said.append(what)
    ear = echo.Ear()
    for at in range(0, len(sound) - echo.BLOCK, echo.BLOCK):
        ear.hear(sound[at : at + echo.BLOCK], at)
    clicks = [one["sample"] for one in said if "heard" in one]
    shift = clicks[-1] - clicks[0] - round((clicks[-1] - clicks[0]) / echo.EVERY) * echo.EVERY
    # Where the sound begins is a break too.
    said = [one for one in said if one["at"] > 0]
    return sum("broken" in one for one in said), sum(one.get("silent", 0) for one in said), shift


def clicks(change):
    """Which clicks it finds, in turn."""
    sound = echo.signal() * 3
    change(sound)
    said = []
    echo.say = lambda **what: said.append(what)
    ear = echo.Ear()
    for at in range(0, len(sound) - echo.BLOCK, echo.BLOCK):
        ear.hear(sound[at : at + echo.BLOCK], at)
    return [one["heard"] for one in said if "heard" in one]


class Ear(unittest.TestCase):
    def looks(self, change, breaks, silent, shift):
        found = heard(change)
        self.assertEqual((found[0], found[2]), (breaks, shift))
        self.assertAlmostEqual(found[1], silent, delta=30 * max(1, breaks))

    def test_whole_sound_is_whole(self):
        self.looks(lambda sound: None, 0, 0, 0)

    def test_a_piece_that_is_gone(self):
        def change(sound):
            del sound[SECOND : SECOND + PIECE]

        self.looks(change, 1, 0, -PIECE)

    def test_silence_in_place_of_pieces(self):
        for count in (1, 5):

            def change(sound):
                sound[SECOND : SECOND + count * PIECE] = array.array("h", bytes(2 * count * PIECE))

            with self.subTest(count=count):
                self.looks(change, 1, count * PIECE, 0)

    def test_silence_that_was_put_in(self):
        def change(sound):
            sound[SECOND:SECOND] = array.array("h", bytes(2 * PIECE))

        self.looks(change, 1, PIECE, PIECE)

    def test_silence_and_then_a_hole_of_the_same_size(self):
        def change(sound):
            sound[SECOND:SECOND] = array.array("h", bytes(10 * PIECE))
            del sound[SECOND + 6 * PIECE : SECOND + 11 * PIECE]

        self.looks(change, 2, 5 * PIECE, 0)

    def test_a_click_that_is_not_there_whole_is_taken_for_no_other(self):
        whole = [(click, click * echo.EVERY + echo.EVERY // 2) for click in range(echo.CLICKS)]
        for click, begin in whole:
            for cut in (0, 96, 204, 300):
                size = echo.WIDTH * (click + 1)
                if cut >= size:
                    continue

                def begins(sound):
                    sound[:] = array.array("h", bytes(2 * 100 * PIECE)) + sound[begin + cut :]

                def is_there(sound):
                    del sound[: begin + cut]

                def ends(sound):
                    # Of the second time, so that there is always one before.
                    del sound[echo.CLICKS * echo.EVERY + begin + size - cut :]
                    sound.extend(array.array("h", bytes(2 * 100 * PIECE)))

                with self.subTest(click=click, cut=cut):
                    # One that begins with the sound cannot be told from a cut one.
                    for change in (begins, is_there):
                        self.assertEqual(clicks(change)[0], (click + 1) % echo.CLICKS)
                    # One that nothing comes after can be cut too.
                    self.assertEqual(clicks(ends)[-1], (click - 1) % echo.CLICKS)

    def test_long_silence_is_said_while_it_lasts(self):
        def change(sound):
            sound[SECOND : SECOND * 4] = array.array("h", bytes(2 * 3 * SECOND))

        self.looks(change, 1, 3 * SECOND, 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
