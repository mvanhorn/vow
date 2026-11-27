# wordfreq
Read all of standard input. Split it into words: a word is a maximal run of ASCII letters (a-z, A-Z) or apostrophes inside letters is NOT special; treat any non-letter character as a separator. Lowercase every word.
Print the 3 most frequent words, one per line, as `word count`. Order by count descending, then by word ascending. If there are fewer than 3 distinct words, print all of them. If there are no words, print nothing.
