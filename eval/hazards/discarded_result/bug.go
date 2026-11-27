package main

import (
	"fmt"
	"strings"
)

func main() {
	name := "  Ada  "
	strings.TrimSpace(name)
	fmt.Printf("[%s]\n", name)
}
