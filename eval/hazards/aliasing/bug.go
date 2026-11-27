package main

import "fmt"

func main() {
	original := []int{1, 2, 3}
	draft := original
	draft[0] = 99
	fmt.Println(original[0])
}
