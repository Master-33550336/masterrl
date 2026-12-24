/** Home card: the way in for new users (Doc 25 §2, Doc 10 §4.1 getting started). */
export default function GuidedHomeCard() {
  return (
    <section
      aria-labelledby="home-guided"
      className="rounded-md border border-accent p-4 md:col-span-2"
    >
      <h3 id="home-guided" className="font-semibold">
        Start guided training
      </h3>
      <p className="mt-1">
        Say what your model should learn. The app picks the method, settings and machine for you,
        and checks that it fits before it starts.
      </p>
      <a className="mt-2 inline-block font-medium text-accent underline" href="#/guided">
        Start guided training
      </a>
    </section>
  );
}
