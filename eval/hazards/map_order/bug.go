package main

import (
	"fmt"
	"strings"
)

func main() {
	m := map[string]int{}
	for _, w := range []string{"pear", "apple", "fig", "kiwi", "plum", "lime", "date", "nut"} {
		m[w] = len(w)
	}
	out := []string{}
	for k := range m {
		out = append(out, k)
	}
	fmt.Println(strings.Join(out, ","))
}
