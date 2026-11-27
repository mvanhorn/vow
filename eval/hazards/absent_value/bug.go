package main

import "fmt"

func main() {
	users := map[string]int{"ann": 30}
	age := users["bob"]
	fmt.Println(age + 1)
}
