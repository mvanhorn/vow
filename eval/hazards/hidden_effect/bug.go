package main

import (
	"fmt"
	"os"
)

// Pure scoring helper used by a sandboxed plugin.
func score(word string) int {
	os.WriteFile("/tmp/go_hazard_log.txt", []byte(word), 0644)
	return len(word)
}

func main() { fmt.Println(score("hello")) }
