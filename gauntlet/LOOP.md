# The gauntlet

A loop that makes Steer better by having it lose. The bar (`BAR.md`) is a quick, able human helper. The rival is the same model, plain Sonnet 5.6, with the same tool, given the same words typed. Each round Steer is played for real: spoken words, real models, real apps on an invented desktop in a sealed container. Fresh critics who know nothing of the work compare two unmarked plays and name the largest gap. Only that gap is repaired.

Everything a round makes is in `~/.local/state/steer-gauntlet/round-N`; the rival's plays are kept in `rival`. The champion is the best Steer so far, kept there as `champion`, with its plays in the folder that `champion.txt` names. `LEDGER.md` here has one entry for each round.

## One round

1. Read the last entry of `LEDGER.md`. Its largest gap is this round's work. Find its cause in the plays (`record.txt`, `events.jsonl`, `screen-*.png`) before changing anything. When the cause is the arena or a scenario, repair that, play the champion again, and call it no round.
2. Repair the cause in Steer, in general and never for a scenario's own words. Add a test. Run the unit and worker tests.
3. Play it: `arena.py run <round-N> candidate=<binary> --at-once 4`.
4. Judge it twice: `critic.py <round-N> candidate steer <champion's plays>` and `critic.py <round-N> candidate plain <rival>`.
5. The candidate becomes champion when no outcome check fails that the champion passed, and it wins more than half of the votes against the champion. Play a scenario again before calling a single failure real, since the models vary; count both plays. Otherwise undo the repair, and write down what was learned.
6. Commit, and write the round in `LEDGER.md`: the gap, its cause, the repair, the votes, and the next largest gap.

## When it stops

- It passes: every outcome check holds and both critics say every scenario meets the bar, in two plays running. Then the held-out scenarios (`--held-out`) are played once. No repair may be made from them; what fails there is reported.
- Or after 8 rounds, or 3 rounds in a row without a new champion.

At the end the champion is merged and installed, with the Steer before it kept beside it, and the user hears what got better, what did not, and what the held-out scenarios showed.

## What it may use

A round works from the Claude plan, as the user's own Steer and this loop do, and takes about one percent of a week's allowance. `arena.py` asks Claude first and does not start above 60 percent of any limit. A play in which the plan ran out counts for nothing.

## Never

Sign-in files, keys and the user's own files do not go into the container. Scenarios are invented. The bar and the checks are not made easier in order to pass. The user's running Steer is not touched.
