package main

import "fmt"

func main() {
	var total int64 = 9223372036854775000
	for i := 0; i < 1000; i++ {
		total += 1
	}
	fmt.Println(total)
}
