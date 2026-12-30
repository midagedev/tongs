# Records: tongs beside OpenCode on 124 questions about code, and what it changed, 2026-12-28 to 12-30

tongs lost this comparison as it was run, 75.8 % to 82.5 %. Nearly all of the gap was one defect of tongs: it threw a
finished answer away. That is fixed, and so is a second defect that reading the runs turned up. This page keeps the
result as it was measured, what was found in it, and what the fixes were seen to do.

It was made by the people who write tongs. OpenCode is a different program with its own aims; it is named here with the
version and settings that ran. Every number is `[m: the runs' files, 2026-12-28 to 12-30]` unless it says otherwise.

## What ran

- **Questions.** SWE-Atlas-QnA (`https://huggingface.co/datasets/ScaleAI/SWE-Atlas-QnA`): 124 questions about 11
  open-source repositories, each answered from inside the repository's image and graded against 5 to 26 written criteria,
  1,306 in all.
- **Harnesses.** tongs `f32caae0` (0.1.10 and #116), `--effort high --mode all --sandbox off`; OpenCode 2.6.7,
  `run --auto` with reasoning effort high. Each got the question's text and nothing else. One run a question and harness,
  the two side by side on one server, in one shuffled order fixed before the start.
- **Model.** Qwen4-35B-A3B (NVFP4) on `bloomery-serve` 0.4.17, one RTX 5090, 4 slots of 131,072 tokens. A proxy set
  temperature 1.0, top_p 0.95 and top_k 20 for both.
- **Limits.** No internet, 4 CPUs, 12 GB, 60 minutes a run. Neither harness was told of the limit.
- **Judge.** The same local model with the prompt and the answer format Artificial Analysis publishes for its version of
  this benchmark, one vote a criterion. The dataset's own reference answers met 69 of 70 criteria (the other got no
  vote), and answers taken from another repository met none but the ones that ask that something is *not* said. That is
  an easy test: how well this judge separates a near miss from a hit is not known.

**These scores cannot be set beside a public board of this benchmark.** The judge is another model.

## The result

The main figure was fixed before the batch: for each question the share of criteria met by the last message, then the
mean over questions. The other three were fixed after the runs ended and before any score was read. Intervals are 95 %
bootstrap intervals over questions.

| what is graded | tongs | OpenCode | tongs − OpenCode | all criteria met |
|---|---|---|---|---|
| **1. the last message (main figure)** | 75.8 % | 82.5 % | **−6.7 points [−12.0, −1.5]** | 34 / 51 |
| 2. the same, a run cut at 60 minutes counts 0 | 75.8 % | 79.7 % | −3.9 [−9.4, +1.5] | 34 / 49 |
| 3. the longest message, a cut run counts 0 | 82.8 % | 79.8 % | +2.9 [−1.1, +7.3] | 36 / 49 |
| 4. all finished answers joined, a cut run counts 0 | 82.8 % | 79.7 % | +3.1 [−1.0, +7.2] | 38 / 49 |

- **Line 1 is the result.** Lines 3 and 4 say what the same runs had written, not what tongs handed over.
- **Line 4 is not a win.** Its interval holds 0, and most of the difference is the number of cut runs, 4 to 8. On the 114
  questions where neither run was cut it is +0.5 points.
- **OpenCode met every criterion more often** on every line. On line 4 OpenCode alone did so on 20 questions and tongs
  alone on 9 (sign test, p = 0.061).

What the runs took:

| | tongs | OpenCode |
|---|---|---|
| seconds a run, median | 404 | 757.5 |
| model calls a run, median | 74.5 | 104.5 |
| generated tokens, all runs | 7.10 million | 14.07 million |
| characters of the answer, median | 5,194 | 9,011 |
| cut at 60 minutes | 4 | 8 |

## What was wrong in tongs

### 1. A finished answer was replaced by a remark (#117, in 0.1.11)

When a run ends its turn while a job it started still runs, tongs says so once and asks again. The model had already
given its report; it now said something like "all lab processes are stopped", and only that was the final text. **11 of
the 124 runs** lost an answer of 3,991 to 9,711 characters this way. Ten of those questions make 6.1 of the 6.7 points of
line 1. Of the 104 questions where both runs finished and no answer was lost, the difference is +0.2 points [−2.1, +2.7];
that split was made after the scores were read.

`tongs run` now hands over the answer, a blank line, and what was said about the jobs. The 124 questions were not run
again with it: line 4 is the old runs, graded with the lost text put back.

### 2. A command did not know where its toolchain was (#120, in 0.1.12)

This one came from reading the criteria that tongs missed where OpenCode met all. tongs hands a command a short fixed list
of environment variables, and `GOPATH` was not on it. In an image with its Go modules in `/go`, `go build` looked into an
empty `~/go` and then tried a network that was not there. Most runs found `/go` by themselves; at
least one gave up on building and answered from the source alone.

tongs now passes ten variables that say where a toolchain and its packages are. Names that can hold a credential
(`GOPROXY`) or let a file in the work folder run as code (`PYTHONPATH`) are still passed only when the person names them.

The 38 questions whose image sets `GOPATH=/go` were run again on 2026-12-30 with tongs alone, build `0ff0b11d`:

| runs of 38 | before | after |
|---|---|---|
| looked for modules in the empty `/root/go` | 32 | 7 |
| met a network error while fetching modules | 26 | 6 |
| set `/go` by hand | 27 | 4 |
| score (line 4's rule) | 84.5 % | 87.1 % |

**The fix did what it is for; that it raised the score is not shown**: +2.6 points [−4.3, +9.7], one run a question. The
second batch also had the card to itself and a build with two more changes in it, so its times are not compared.

### What was not changed

tongs's answers are shorter, and OpenCode met all criteria more often, so a prompt that asks for longer answers was the
obvious next step. It was not taken. On the 114 questions without a cut run, tongs alone met 74 criteria and OpenCode
alone 71. In the 19 of them where only OpenCode met all, tongs missed 24 criteria: 2 through the missing `GOPATH`, at
least 3 on a vote that looks wrong, and the rest single details with no cause in common.

One figure pointed the other way. In the third of those questions where tongs's answer was shortest beside
OpenCode's (0.45 of its length), tongs scored 3.9 points lower; in the third where the two were closest (0.82), 6.1 points
higher. The split was made after the scores were read, and it does not say whether the length is the cause.

**So it was tested, on 2026-12-31, and the longer answers did not score better.** The request that had got each question's
main answer was sent again with only the system text changed, so the model answered once more from the same search. Two
texts were tried beside the one that ships: B asks for an answer to every part of the question, each with what was seen;
C is B without "Be brief". B and C were compared on one half of the questions and the better one went to the other
half, by a plan written before any answer: adopt it if it gains at least 1.5 points there.

| | questions | answers a question | the shipped text | the new text | difference (95 % interval) |
|---|---|---|---|---|---|
| first half, B | 57 | 1 | 81.0 % | 81.4 % | +0.4 [−2.5, +3.0] |
| first half, C | 57 | 1 | 81.0 % | 81.8 % | +0.8 [−1.4, +2.9] |
| **second half, C** | 57 | 2 | 82.4 % | 80.8 % | **−1.6 [−4.8, +1.1]** |

C's answers were longer (median 6,341 characters against 5,969 in the second half). The text was not changed. Of 119
questions with such a request, 5 are missing here because one of the texts got no answer: the model went on calling tools.
Same model, sampling and judge as above, on a DGX Spark with bloomery 0.4.17. The test holds the search fixed: it
does not say what the new text would do to a whole run.

## Limits

- One model, one judge, one run a question and harness. The judge is the model that wrote the answers.
- The two harnesses shared one card, so each one's seconds depend on the other's load.
- **One condition was unfair to tongs.** Our Terminal-Bench script passes the image's variables with `--shell-env`; the
  one written for this batch did not, so tongs met the missing `GOPATH` and OpenCode did not. The defect was real for
  anyone who does not pass them.
- 20 questions have Alpine images, where neither program starts. Both got the same glibc and libstdc++, mounted read-only;
  the six runs that had failed to start by then were run again at the end.
- OpenCode 2.6.7 was not run again after 2026-12-29, and newer versions of both will differ.
- The questions' answers and the runs' journals are not published here.
