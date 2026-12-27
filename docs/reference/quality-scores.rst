Quality scores
==============

Background analysis
(:doc:`/architecture/decisions/0011-resumable-background-analysis`) gives
every photo technical scores from 0 to 1 (higher is better). They are
computed on the photo's preview shrunk to 1024 px on the long edge, so
they describe how the photo looks at screen size, not at 100 %. The code
is in :repo:`crates/core/src/quality.rs`.

The loupe shows them as percentages under **Quality**.

Sharpness
---------

The width of strong edges, measured on the full-resolution photo (the RAW
file of a pair): focus blur and camera shake widen it. The five sharpest of
8 × 6 tiles decide, so a soft background does not count against a shot, and
each tile is judged by its worse edge direction. Faces of 250 pixels or more
are measured the same way; smaller ones, and dim faces too grainy to judge,
take the photo's sharpness. The
thresholds were calibrated on 20 MP RAW files from one camera. A photo whose
original cannot be decoded keeps the earlier preview measure (the variance
of the Laplacian).

The sharpness filter and the badge on a thumbnail show the sharper of the
whole photo and its main faces (the largest, and any at least half its
size), so a portrait with a soft background does not count as blurry.

Exposure
--------

Starts at 1 and is reduced for:

- **Blown highlights:** pixels with any channel at 250 or above, beyond
  0.5 % of the image (−0.6 at 10.5 %).
- **Crushed shadows:** pixels whose brightest channel is 5 or below,
  beyond 2 % of the image (−0.4 at 22 %).
- **Overall brightness:** mean luma outside 20–70 % (up to −0.5).

Dark or bright photos taken on purpose (night scenes, high key) score
lower. Use the score to compare photos of the same scene, not across
scenes.

Noise
-----

The noise level is estimated with Immerkær's method in the flattest tenth
of the image, as a standard deviation in brightness levels (0–255). The
score is 0.5 at 5 levels. Clean camera samples measure below 1.5, and
high-ISO samples 3–5.

Overall
-------

The three combined, weighted towards sharpness:
sharpness\ :sup:`0.6` × exposure\ :sup:`0.3` × noise\ :sup:`0.1`.

Versions
--------

The scores are stored with the analyzer version (``technical``, version
2). When the algorithm changes, the version is raised and photos are
rescored in the background.
