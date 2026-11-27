package main

import (
	"fmt"
	"strconv"
)

func main() {
	qty, _ := strconv.Atoi("12a")
	fmt.Println(qty * 2)
}
