package main

import (
	"fmt"
	"sort"
)

func main() {
	xs := []int64{}
	var s int64 = 12345
	for i := 0; i < 2000000; i++ {
		s = (s*1103515245 + 12345) % 2147483648
		xs = append(xs, s)
	}
	sort.Slice(xs, func(a, b int) bool { return xs[a] < xs[b] })
	var acc int64
	for i := 0; i < len(xs); i++ {
		if i%1000 == 0 {
			acc = (acc + xs[i]) % 1000000007
		}
	}
	fmt.Println(acc)
}
