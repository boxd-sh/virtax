// Command reference prints the data source's reference, written from the
// provider's own table, on standard output, for the documentation.
package main

import (
	"fmt"

	"github.com/boxd-sh/virtax/terraform/internal/provider"
)

func main() {
	fmt.Print(provider.Reference())
}
