import { Banner } from "@/ui/banner";

export const title = "Banner";

export default function BannerPart() {
  return (
    <div className="flex flex-col gap-m">
      <Banner tone="ask" says="This installation has no license key." leads="Get a free one." go={() => {}} />
      <Banner tone="warning" says="This installation's license has expired." leads="Get a new one." go={() => {}} />
      <Banner tone="note" says="This installation has no license key." leads="Get a free one." go={() => {}} />
    </div>
  );
}
