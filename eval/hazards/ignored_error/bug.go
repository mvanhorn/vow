package main

import (
	"fmt"
	"strconv"
)

func parsePort(s string) (int, error) { return strconv.Atoi(s) }

func main() {
	parsePort("80x")
	fmt.Println("configured")
}
