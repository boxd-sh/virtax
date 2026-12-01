import * as React from "react"
import { cn } from "@/ui/lib/utils"
import { Switch as SwitchPrimitive } from "radix-ui"

function Switch({
  className,
  ...props
}: React.ComponentProps<typeof SwitchPrimitive.Root>) {
  return (
    <SwitchPrimitive.Root
      data-slot="switch"
      className={cn(
        "peer inline-flex h-4 w-7 shrink-0 items-center rounded-round p-hair transition-colors duration-quick ease-settle outline-none focus-visible:ring-[3px] focus-visible:ring-focus disabled:cursor-not-allowed disabled:opacity-50 data-[state=checked]:bg-accent data-[state=unchecked]:bg-line-strong",
        className
      )}
      {...props}
    >
      <SwitchPrimitive.Thumb
        data-slot="switch-thumb"
        className="pointer-events-none block size-3 rounded-round bg-surface shadow-raised transition-transform duration-quick ease-settle data-[state=checked]:translate-x-3 data-[state=unchecked]:translate-x-0 dark:bg-text"
      />
    </SwitchPrimitive.Root>
  )
}

export { Switch }
