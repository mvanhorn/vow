package main

import (
	"encoding/json"
	"fmt"
	"io"
	"os"
)

func main() {
	input, err := io.ReadAll(os.Stdin)
	if err != nil {
		panic(err)
	}
	var total int64
	for range 32 {
		var root any
		if err := json.Unmarshal(input, &root); err != nil {
			panic(err)
		}
		for _, value := range root.([]any) {
			row := value.(map[string]any)
			if row["active"].(bool) {
				total += int64(row["id"].(float64))
				total += int64(row["readings"].([]any)[0].(float64))
				total += int64(len(row["label"].(string)))
			}
		}
	}
	fmt.Println(total)
}
