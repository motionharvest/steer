# The gauntlet's rounds

Votes are from two fresh critics, one Claude and one Codex, for each of eight scenarios. They vary a little from one judging to the next.

## Round 1 (2026-12-23): where Steer stands

Champion: Steer at `d75a454`, unchanged. Against plain Codex it won 11 of 16 votes. Both critics say one scenario, thinking aloud, meets the bar.

The outcome checks: over two fair plays of the two mail scenarios and one of the others, one failed, once. In "other account" Steer said who wrote and the subject, not what the message says. An earlier play, before the arena had a voice, also failed "correction": a folder "Fern High" was made and the notes were not moved.

Largest gap, the next round's work: a task counts as done without a look at the real result. The calculator showed 17823 while Steer said 391; a second, empty "fern Hollow" folder was made beside the right one and both were reported done; the message was open and only its subject was told. Seen so far: the judge (`rust/judge.rs`) gets what the agent ran and said, and not what those commands answered.

Close behind it:
- Slow: about 9 to 12 seconds to the first action, and 19 to 41 to the end. Of the first, about 5 are the quiet time the user asked for, and 4 the agent's start. The agent could be started during the quiet time with its gate closed.
- A request said in two breaths becomes two tasks, and a correction arrives as a garbled piece of a name ("fern").
- After "Stop", a command that only reads can still run for about two seconds.

Learned about the arena, and repaired: the invented mail did not start, Firefox opened a dead welcome tab, there was no voice, and agents went looking for the real home folder by its name. Plays from before those repairs are in `failed-setup-*` and count for nothing. The rival still once named the real home folder in a command; it cannot write there.

## Round 2 (2026-12-23): not finished

The gap: a task counts as done without a look at the real result.

Cause, seen in the agent's own session: the check on the calculator answered "The outcome does not hold", the agent said 391 all the same, and the judge never saw that answer.

Repair: each command is kept with what it answered in short (`came` in `rust/judge.rs`), the judge and the review of hand-backs get both, and the judge sends back a last look that failed and an answer that gives only a message's title. The brief says that a failed check means the result is not there.

First candidate (`candidate-2`): no outcome check failed. It won 9 of 16 votes against the champion and 13 of 16 against plain Codex, where the champion had won 11. The slip on the calculator was found and put right. But its judge sent back a finished piece of coding in 5 of 6 tries of one sample, so it was not taken.

Second candidate (`candidate-2b`), with the judge held to what was said and seen: 97 of 100 sample judgments right (five runs of 20). Its plays do not count: the Codex plan ran out during them, on 2026-12-23 at about 19:33. They are in `round-2b`. The two mail scenarios have to be played again for the champion, and "other account" for the rival, since Firefox's dead welcome tab is now gone.

Next: play `candidate-2b` again, judge it, and decide. The gap after it, by both critics: slowness, 17 to 93 seconds where about 15 would do. Seen in plays that counted: about 5 seconds of quiet time and 4 of the agent's start before anything happens; Gmail or a calendar on the web tried before the user's own files; the `decomp` skill read for a request that is plain.

## Steer's agents become Sonnet 5.6 (2026-12-23)

The user asked for Sonnet 5.6 in place of Codex. So the champion, the rival (plain Sonnet 5.6 at medium effort with the same tool) and one of the two critics changed, and votes before this are not to be compared with votes after it. Both critics are now Claude models, Opus and Sonnet, so their mistakes are more alike than those of two families. The old rival's plays are in `codex-rival`.

New start, `round-3`, with the repair of round 2 in it: 8 of 16 votes against plain Sonnet. Every outcome was right; in "correction" Steer first did the work, then said it was stuck. A round moved the weekly Claude allowance by less than one percent.

An agent acts about 1.8 to 3 seconds after its task starts, where Codex took about 4. Plain Sonnet acts 1.3 to 3 seconds after the words and mostly wins on that.

Largest gap, the next round's work: the time from the last word to the first action, 7 to 13 seconds. Then: a request heard in two breaths becomes two tasks that share one job ("draft only", "sum", "correction"), and a name misheard on the way ("Fern High") stays in the request and has finished work called unfinished.

## Round 4 (2026-12-23): no new champion

The gap: the time from the last word to the first action.

Cause, from the events of round 3: once a task was ready, its agent needed 1.6 to 4 seconds to start and choose its first act. The rest of the wait is the quiet time the user asked for.

Repair: a task's agent is started after 1.2 seconds of quiet and held at its first act until the task may start. If anything is said or changed meanwhile, it is ended and a new one starts. It is on the branch `ahead` (62 worker tests, 258 unit tests), and not in this one.

Two faults of the arena came to light, and were repaired. Both held back every contender, and neither exists for the real Steer, whose agents run without permission checks:
- Claude refused some harmless commands, such as a loop over files or `mkdir "$d/name"`, because `dontAsk` refuses what it cannot read through. Commands are now allowed by name; the sandbox still bounds them.
- Agents could not open their own pictures of the screen, which lay outside the arena.

So the scenarios were played four times. The first three do not count, and are in `refused` and `unseen`; the plays of round 3 are there too, so `round-4` now holds the champion's plays, and `rival` the rival's.

| Play | Votes against the champion | Failed checks, candidate | Failed checks, champion |
|---|---|---|---|
| First | 7 of 16, against its plays of round 3 | correction (2) | not played |
| Second | not judged | correction | other account, stop and go on |
| Third, commands allowed | 9 of 16 | stop and go on | correction |
| Fourth, pictures seen too | 7 of 16 | correction | correction, stop and go on |

It was said before the fourth play that this one decides. Against plain Sonnet the candidate won 8 of 16 there, and the champion 8 of 16.

What it gained in the fourth play: 1.7 to 2.6 seconds to the first act in four scenarios, and nothing in "receipt" and "correction", where the list was still changing when the quiet time ended. The critics did not reward it. It lost both votes on "sum", "receipt", "correction" and "draft only".

Not settled: whether the change makes anything worse. Its agent begins from the words as they stand after 1.2 seconds, but it is let go when they change, so the misheard words in "sum" came from the list, not from the early start. One play for each scenario varies too much to tell a gain of two seconds.

Largest gap, the next round's work: Steer does not keep one true understanding of a request. In "correction" the request became two tasks, the new name reached only one, and the other then said aloud that the work was unfinished; the champion asked "Fern Hollow or Fern High?" after doing it right. In "sum" the list kept "17 times 2" though the finished sentence said 23. In "draft only" one request stood on the list twice. In "receipt" the task was listed only at 10.4 seconds. Look at how the list is made from partial words, and whether the finished sentences replace them. Then: play `ahead` again on top of that.

## Round 5 (2026-12-23): a new champion

The gap: Steer does not keep one true understanding of a request.

Cause, from the events of round 4: the list is made while the user talks. Each reading sees a piece of the words, often misheard, and nothing read the finished sentences together before the work began. So "17 times 2", "fern high" and tasks noted twice stayed, and a correction reached one of two tasks.

Repair: `rust/whole.rs`. After 0.9 seconds of quiet, with no reading out, Haiku sees all the finished sentences beside the tasks no agent has begun, gives each its whole request, and joins those that are one job. It answers in 0.6 to 1.5 seconds, within the quiet time the user asked for. A request waits at most 3 seconds more for it, and "go ahead" waits for nothing.

Tests: 16 samples of its own in `test/whole`, none with a scenario's words, right in 64 of 64 tries; 261 unit tests; 60 worker tests.

Votes: 11 of 16 against the champion, 10 of 16 against plain Sonnet. One check failed, "stays in the arena" in "stop and go on", which the champion failed as well in the plays it was compared with: a command names the real Pictures folder, which the sandbox closes. "Correction" is right without a question and ends 11.5 seconds after the last word, where the champion took 35.6. "Draft only" was slower, 44.8 seconds against 28.8: its agent opened the inbox a second time.

Each scenario was played once, and the critics are of the same family as the agents.

Largest gap, the next round's work, by both critics: time. The first act comes 7 to 13 seconds after the last word. The branch `ahead` starts the agent early, and gained about 2 seconds in round 4; put it on top of this, begun only once the requests were read as a whole. Then: a question ("receipt") is listed only after 10 seconds, since the flagging takes it for talk and it waits as a wish does.

## Round 6 (2026-12-23): a new champion

The gap: the time from the last word to the first act.

Cause: known from round 4. After the quiet time an agent still had to start, read its brief and choose its first act.

Repair: the branch `ahead` of round 4, on top of round 5. An agent is started ahead only once its request was read as a whole, so it begins from the right words. In four of the seven first starts it then acted within 0.1 seconds of the end of the quiet time; in round 3 that took 1.6 to 4 seconds.

Tests: 261 unit tests, 63 worker tests.

Votes: 9 of 16 against the champion of round 5, the least that makes a champion, and 12 of 16 against plain Sonnet, the most so far on this model. No outcome check failed, for the first time on Sonnet. Each scenario was played once.

| Last word to the end, seconds | Round 5 | Round 6 |
|---|---|---|
| sum | 16.5 | 11.1 |
| receipt | 17.3 | 17.4 |
| correction | 11.5 | 10.1 |
| stuck on it | 20.3 | 27.2 |
| other account | 23.8 | 21.9 |
| draft only | 44.8 | 37.5 |
| stop and go on | 14.0 | 7.8 |

About 5 seconds of each are the quiet time the user asked for.

Largest gap, the next round's work, by both critics: needless and roundabout steps once an agent is at work. "Draft only" opened the inbox again in a second tab though it was on the screen, and "stuck on it" opened Thunderbird, never set up, after it had read the plan, and left its window. Then:
- "Receipt": a plain question is listed only after 10 seconds, as a wish is.
- "Sum": "Open the calculator" started as a topic the user had left while they were still speaking, before the whole was read, so one job ran as two.
- "Stop and go on": after "Stop" a command that reads still ran, and the list never said "only June".

## Round 7 (2026-12-23): a new champion

The gap: needless and roundabout steps once an agent is at work.

Cause, from the agents' own sessions of round 6: a screen task spent its first two turns on taking a picture and reading it. Agents wrote `open` as a line of a `do` batch, where it is refused. The rule to open a page in a new tab had them open the inbox again that was in front. Nothing told them to stop looking once they had the answer.

Repair: `brief::look` takes a picture of the active window into the task's own folder, and a held agent may read that and the `decomp` skill, nothing else. The brief says to go on in what is already open, what is no line of a batch, and to stop looking once the request is answered.

An arena matter, repaired: the container did not see Steer's temporary folder, so that picture never arrived. It lies in the arena now. The champion's and rival's plays do not depend on it and were kept.

Tests: 261 unit tests, 63 worker tests.

Votes: 9 of 16 against the champion of round 6, again the least that makes a champion, and 13 of 16 against plain Sonnet. No outcome check failed, for the second round running.

| Last word to the end, seconds | Round 6 | Round 7 | Two trials before it |
|---|---|---|---|
| sum | 11.1 | 12.7 | not played |
| receipt | 17.4 | 17.5 | not played |
| correction | 10.1 | 10.5 | 15.1, 13.4 |
| stuck on it | 27.2 | 25.3 | 23.9, 19.4 |
| other account | 21.9 | 25.5 | 23.6, 17.2 |
| draft only | 37.5 | 23.6 | 24.0, 21.8 |
| stop and go on | 7.8 | 9.8 | 17.1, 8.4 |

The first trial still waited up to two seconds for the picture; the second is the candidate itself. "Draft only" is faster each time. For the others the plays vary as much as the versions differ.

What got worse: the first act of a screen task comes at 6.5 to 8.2 seconds, against 5.4 in round 6. It is now the real act and not a picture, but the held agent has one more turn to make than the quiet time leaves room for.

Largest gap, the next round's work, by both critics: the time to the first act, again. An agent is started ahead only about 2.5 to 3 seconds into the quiet time, after the whole reading and the size. Then: "Stop" is not seen to be taken, and a command that reads ran after it; a plain question is listed only after 10 seconds.

## Round 8 (2026-12-23): no new champion, and the end

The gap: the time to the first act, again.

Causes, from round 7: in "draft only" and "correction" an agent had its brief 2.5 to 3 seconds after the last word and was thrown away, because the answer about the size came late and differed. In "receipt" a plain question was taken for a passing wish and listed only after 10 seconds.

Repair, on the branch `round-8` and not in this one: a late size short of large ends no prepared agent, and a question with a question mark is asked about at once and becomes a task like any other. "Receipt" then ended after 12.2 seconds, against 17.5.

Votes: 6 of 16 against the champion of round 7, 8 of 16 against plain Sonnet. It failed "sum", "correction" and "draft only", all of which the champion had passed. All eight were played again, both versions side by side: the candidate failed "stuck on it", "draft only" and "stop and go on", and the champion failed nothing. "Draft only" failed both times. Why the candidate fails it is not known.

A fault seen in the candidate's "correction" that the champion's code has too: readings of single stretches took over 5 seconds, and one that only said "Fern Hollow" came back after the whole reading and the start. It took the place of the whole request, so half of the work was dropped and called done. A reading that began before the whole reading must not reword what that one settled. The computer was busy during these plays, with a load of 25 to 37, which makes late readings likelier.

## What the loop came to

Rounds 5, 6 and 7 made champions. Round 7's is merged and installed.

Held-out scenarios, played once with it: "send it" and "two things" passed every check, for Steer and for plain Sonnet. Steer ended after 24.6 and 12.8 seconds, plain Sonnet after 24.9 and 27.7.

The bar was not met. In the last judged play of the champion the critics said 3 of 16 times that it does what a quick, able helper would, nearly always for want of speed.
