import { CopyText } from "@/ui/copy";

export const title = "CopyText";

export default function CopyPart() {
  return (
    <div className="flex max-w-[560px] flex-col gap-l">
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Inline, whole and shortened</h3>
        <div><CopyText value="10.0.0.7" /></div>
        <div><CopyText value="m-7f3a9c2e5b1d4e8fa0c6" shorten /></div>
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Block</h3>
        <CopyText showing="block" value={"vx machine new web-1 --image ubuntu-24.04 --memory 4GiB --disk data-1 --network default --label env=prod"} />
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Secret</h3>
        <CopyText showing="secret" value="vxk_live_7Hq2LmZ0p4bX9sD1eR6tW3yU8cV5nA0" />
      </div>
    </div>
  );
}
