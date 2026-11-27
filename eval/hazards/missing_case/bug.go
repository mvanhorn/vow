package main

import "fmt"

type Status int

const (
	Active Status = iota
	Suspended
	Closed
)

func fee(s Status) int {
	switch s {
	case Active:
		return 0
	case Suspended:
		return 5
	}
	return 0
}

func main() { fmt.Println(fee(Closed)) }
