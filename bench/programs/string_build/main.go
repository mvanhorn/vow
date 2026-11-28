package main

import (
	"fmt"
	"strconv"
	"strings"
)

func main() {
	labels := []string{"ready", "café", "busy", "東京"}
	var report strings.Builder
	var digits [20]byte
	for row := 0; row < 250000; row++ {
		report.Write(strconv.AppendInt(digits[:0], int64(row), 10))
		report.WriteString(": ")
		report.WriteString(labels[row%4])
		report.WriteByte('\n')
	}
	text := report.String()
	var checksum uint64
	for i := 0; i < len(text); i++ {
		checksum += uint64(i%251+1) * uint64(text[i])
	}
	fmt.Println(len(text), checksum)
}
