package main

import (
	"fmt"
	"strconv"
)

func main() {
	counts := map[string]int{}
	var s int64 = 7
	for i := 0; i < 1000000; i++ {
		s = (s*1103515245 + 12345) % 2147483648
		w := "w" + strconv.FormatInt(s%5000, 10)
		counts[w]++
	}
	best, bestn := "", 0
	for k, v := range counts {
		if v > bestn || (v == bestn && k < best) {
			best, bestn = k, v
		}
	}
	fmt.Println(len(counts), best, bestn)
}
