# intervals
First line: integer N. Next N lines: `start end` integers with start <= end, describing closed intervals [start, end]. Then zero or more lines `? x` (point queries) until end of input; ignore blank lines.
Merge overlapping or touching intervals (two intervals touch when one's end + 1 == the other's start, e.g. [1,3] and [4,6] merge into [1,6]).
Print the merged intervals in ascending order as `start end`, one per line, then a line `total N` where N is the count of integers covered. Then for each query print `x in [s, e]` naming the merged interval containing x, or `x out`.
