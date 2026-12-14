//! Example extension: all four provider kinds plus custom-dictionary storage commands.
//! Completion from the document & dictionary (with detail), English spell checking with suffix stemming + persistent
//! custom words, rich word-count status item (with reading time tooltip), and Markdown ATX + Setext outline.

use drin_ext::{CommandResult, Completion, Context, Error, Extension, Misspelling, OutlineItem, Status};
use std::collections::{BTreeMap, HashSet};

/// Common English root words (combined with suffix stemming to cover thousands of everyday forms).
const DICTIONARY: &str = "\
a able about above accept access account across act action active actual add address admin admit adopt advance \
advice affect afford after again against age agency agent agree ahead aid aim air album alert algorithm align \
all allow almost alone along already also alter always am among amount an analysis analyze ancient and anger \
angle animal announce annual another answer any anyone anything apart api app appear apple apply approach \
approve april archive area argue arm around arrange array arrive art article artist as ask aspect assert \
asset assign assist assume assure at attach attack attempt attend attention attitude audio audit august author \
auto available average avoid awake award aware away \
back background backup bad bag balance ball band bank bar base basic basis batch battle be beach bear beat \
beautiful because become bed before begin behalf behave behind belief believe belong below bench bend benefit \
beside best bet better between beyond big bill billion binary bind bio bird birth bit bite black blade blame \
blank blast blend blind block blog blood blow blue board boat body bold bolt bomb bond bone book boolean boost \
boot border bore born borrow boss both bother bottle bottom bounce bound box boy brain branch brand brave bread \
break breath breed bridge brief bright bring broad broken brother brown brush bubble bucket budget buffer bug \
build bulk bullet bunch bundle burden burn burst bury bus bush business busy but butter button buy buyer by byte \
cabin cable cache cafe cage cake calculate calendar call calm camera camp campaign can cancel cancer candidate \
candle candy cap capable capacity capital captain capture car carbon card care career careful carry cart case \
cash cast castle cat catch category cause caution cave cease ceiling celebrate cell center central century \
certain chain chair challenge chamber champion chance change channel chapter character charge chart chase cheap \
check cheek cheer cheese chef chemical chest chicken chief child chip choice choose church circle circuit cite \
citizen city civil claim clamp class classic clause clean clear clerk click client cliff climate climb clinic \
clip clock clone close cloth cloud club clue cluster coach coal coast coat code coffee coin cold collapse \
collect college color column combine come comfort command comment commit common community compact company \
compare compete compile complain complete complex component compose compute concept concern concert conclude \
concrete condition conduct confer config confirm conflict conform confuse connect consent consider consist \
console constant construct consult consume contact contain content contest context continue contract contrast \
contribute control convert convey cook cool cooperate copy core corner corporate correct cost cotton couch \
could council count counter country county couple courage course court cousin cover cow crack craft crash \
create credit crew crime crisis crisp criteria critic crop cross crowd crown crucial crude cruel cruise crush \
cry crystal cube culture cup cure curious current cursor curve custom customer cut cycle \
dad daily damage damp dance danger dare dark data database date daughter dawn day dead deal dealer dear death \
debate debt debug decade decay december decide decision deck declare decline decode decorate decrease dedicate \
deep default defeat defend defense define definite degree delay delete delicate deliver demand demo democracy \
demonstrate deny depart depend depict deploy deposit depth derive describe desert deserve design desire desk \
desktop despite destroy detail detect determine develop device devil devote diagram dial dialog diamond diary \
dictate dictionary did die diet differ different difficult dig digest digital dignity dim dimension dine dinner \
dip direct director dirt disable disagree disappear disaster disc discipline disclose discount discover discuss \
disease dish disk dismiss display dispute distance distinct distinguish distribute district disturb dive diverse \
divide divine division do dock doctor document dog doll domain domestic dominant dominate donate done donor door \
dose dot double doubt down draft drag drain drama draw drawer dream dress drift drill drink drive driver drop \
drug drum dry dual duck due dull dumb dump during dust duty dynamic \
each eager ear early earn earth ease east easy eat echo economy edge edit editor educate effect effective \
efficient effort egg eight either elaborate elbow elder elect electric element elevate eleven else email embed \
embrace emerge emergency emotion emphasis employ empty enable encode encounter encourage end endorse endure \
enemy energy enforce engage engine engineer enhance enjoy enormous enough ensure enter enterprise entertain \
entire entitle entity entry envelope environment episode equal equip equity era erase error escape especially \
essay essential establish estate estimate etc eternal ethics ethnic europe evaluate even evening event eventual \
ever every everyone everything evidence evil evolve exact exam examine example exceed excel except exchange \
excite exclude excuse execute exercise exhibit exist exit expand expect expense experience experiment expert \
explain explicit explode explore export expose express extend extent external extra extract extreme eye \
fabric face facility fact factor factory fade fail faint fair faith fall false fame familiar family famous fan \
fancy far farm fashion fast fat fatal fate father fault favor favorite fear feature february federal fee feed \
feel fellow female fence festival fetch fever few fiber fiction field fifteen fifth fifty fight figure file \
fill film filter final finance find fine finger finish fire firm first fiscal fish fit five fix flag flame \
flash flat flavor flaw flee fleet flesh flex flight flip float flock flood floor flow flower fluid flush fly \
focus fog fold folk follow fond food fool foot football for forbid force forecast foreign forest forever forget \
forgive fork form formal format former formula forth fortune forty forum forward foster found foundation founder \
four fourth fraction fragile frame framework frank free freedom freeze french frequent fresh friday friend \
friendly fright from front frost fruit frustrate fuel full fun function fund fundamental funny fur furnish \
furniture further fury fuse future \
gain galaxy gallery game gang gap garage garbage garden garlic gas gate gather gauge gaze gear gender gene \
general generate generous genius gentle genuine geography gesture get ghost giant gift girl give glad glance \
glass glide global globe gloom glory gloss glove glow glue go goal goat god gold golf gone good goodbye goods \
govern government grab grace grade gradual graduate grain grand grant grape graph grasp grass grateful grave \
gravity gray great green greet grey grid grief grill grim grin grind grip grocery gross ground group grow \
growth guarantee guard guess guest guide guilt guitar gulf gun gut guy gym \
habit habitat hair half hall halt hammer hand handle hang happen happy harbor hard hardly harm harmony harvest \
hash haste hat hate haul have hazard he head headline heal health heap hear heart heat heaven heavy heel \
height heir helicopter hell hello helmet help hence her herb herd here heritage hero hesitate hey hi hidden \
hide high highlight highway hill him hint hip hire his history hit hive hobby hold hole holiday hollow holy \
home homework honest honey honor hook hope horizon horn horror horse hospital host hot hotel hour house hover \
how however huge human humble humor hundred hung hunger hunt hurry hurt husband hut hybrid \
i ice icon idea ideal identical identify identity idle if ignore ill illegal illness illustrate image imagine \
immediate immense immune impact impair impart implement imply import impose impossible impress improve impulse \
in incentive incident include income increase indeed index indicate indoor induce industry infant infect infer \
infinite inflation influence inform initial initiate inject injure ink inner innocent input inquire insect \
insert inside insight insist inspect inspire install instance instant instead instinct institute instruct \
instrument intact integer integrate intellect intend intense intent interact interest interior internal \
internet interpret interrupt interval intervene interview intimate into introduce invade invalid invent invest \
invite invoke involve iron island isolate issue it item its itself \
jacket jail jam january jar jaw jazz jealous jeans jet jewel job join joint joke journal journey joy judge \
juice july jump june jungle junior jury just justice justify \
keen keep kernel key keyboard kick kid kill kilo kind king kingdom kiss kit kitchen knee knife knock knot know \
knowledge \
label labor laboratory lack ladder lady lake lamb lamp land landscape lane language lap laptop large laser last \
late later latest latin latter laugh launch laundry law lawn lawsuit lawyer lay layer lazy lead leader leaf \
league leak lean leap learn lease least leather leave lecture left leg legacy legal legend legislation leisure \
lemon lend length lens less lesson let letter level lever liable liberal liberty library license lid lie life \
lift light like likely limb limit line linear linen linger link lion lip liquid list listen literal literature \
little live load loan lobby local locate lock lodge log logic logo lone long look loop loose lord lose loss \
lost lot loud lounge love lovely low lower loyal luck luggage lumber lump lunch lung luxury \
machine mad magazine magic magnet mail main maintain major majority make male mall mama man manage manager \
mandate manner manual manufacture many map maple marble march margin marine mark market marriage marry mask \
mass massive master match mate material math matter mature max maximum may maybe mayor me meal mean meaning \
meanwhile measure meat mechanic mechanism medal media medical medicine medium meet meeting melt member memory \
mental mention menu merchant mercy mere merge merit merry mesh mess message metal meter method metric metro \
micro middle midnight might mild mile military milk mill million mind mine mineral minimal minimum minister \
minor minority minus minute miracle mirror miss missile mission mistake mix mixture mobile mode model moderate \
modern modest modify module moisture mold molecule moment monday money monitor monkey monster month mood moon \
moral more moreover morning mortgage most mostly mother motion motivate motor mount mountain mouse mouth move \
movement movie much mud multiple multiply murder muscle museum music must mutual my myself mystery myth \
nail naked name narrative narrow nation native natural nature naval navigate near nearby nearly neat necessary \
neck need needle negative neglect negotiate neighbor neither nerve nest net network neutral never nevertheless \
new news newspaper next nice night nine ninety no noble nobody nod noise nominate none nonetheless noon nor \
norm normal north nose not notable note notebook nothing notice notify notion noun novel november now nowhere \
nuclear number numerous nurse nut \
oak obey object oblige observe obtain obvious occasion occupy occur ocean october odd odds of off offend \
offer office officer official offset often oh oil ok okay old olive olympic omit on once one ongoing onion \
online only onto open opera operate opinion opponent opportunity oppose opposite opt optic optimal option or \
oral orange orbit order ordinary organ organic orient origin original other otherwise ought our ours ourselves \
out outcome outdoor outer outfit outlet outline output outside outstanding oven over overall overcome overlook \
overnight oversee owe own owner oxygen \
pace pack package pad page paid pain paint pair palace pale palm pan panel panic paper parade parallel parent \
park parking parliament part partial participate particle particular partly partner party pass passage passenger \
passion passive past paste pat patch path patience patient patrol pattern pause pave pay payment peace peak \
peanut pear peasant peculiar pedal peek peel peer pen penalty pencil pending penetrate penny people pepper per \
perceive percent perception perfect perform perhaps period permanent permission permit persist person personal \
perspective persuade pet phase phenomenon philosophy phone photo phrase physical piano pick picnic picture pie \
piece pig pile pill pillow pilot pin pine pink pioneer pipe pit pitch pity pixel pizza place plain plan plane \
planet plant plastic plate platform play player plaza plea plead pleasant please pleasure pledge plenty plot \
plow plug plunge plural plus pocket poem poet poetry point poison poke pole police policy polish polite \
political politics poll pollute pond pony pool poor pop popular porch pork port portable portion portrait pose \
position positive possess possible post pot potato potential pottery pound pour poverty powder power practical \
practice praise pray prayer preach precede precious precise predict prefer pregnant premise premium prepare \
prescribe presence present preserve president press pressure presume pretend pretty prevail prevent previous \
price pride priest primary prime primitive prince princess principal principle print prior priority prison \
privacy private prize pro probable probe problem proceed process produce product profession profile profit \
program progress project prominent promise promote prompt proof proper property proportion proposal propose \
prospect protect protein protest proud prove provide province provision provoke proxy public publish pull \
pulse pump punch punish pupil puppy purchase pure purple purpose purse pursue push put puzzle \
qualify quality quantity quarter queen query quest question queue quick quiet quit quite quiz quote \
rabbit race rack radar radical radio rage raid rail rain raise rally ram ranch random range rank rapid rare \
rat rate rather ratio rational raw ray reach react read reader ready real realize really realm rear reason \
rebel rebuild recall receipt receive recent recipe recipient recognize recommend record recover recruit red \
reduce refer reference reflect reform refuge refuse regard regime region register regret regular regulate \
reign reinforce reject relate relation relative relax release relevant reliable relief religion rely remain \
remark remedy remember remind remote remove render renew rent repair repeat replace reply report represent \
republic request require rescue research resemble reserve resident resign resist resolve resort resource \
respect respond response rest restaurant restore restrain restrict result resume retail retain retire retreat \
return reveal revenue reverse review revise revive revolt reward rhythm rib ribbon rice rich rid ride ridge \
rifle right rigid ring riot rip ripe rise risk ritual rival river road roar roast rob robot robust rock rocket \
rod role roll roman romance roof room root rope rose rot rotate rough round route routine row royal rub \
rubber rubbish rude rug ruin rule ruler rumor run rural rush rust \
sack sacred sad saddle safe safety sail saint sake salad salary sale salmon salt same sample sanction sand \
sandwich satellite satisfy saturday sauce save saving saw say scale scan scandal scarce scare scatter scene \
schedule scheme scholar school science scope score scout scrap scratch scream screen screw script scroll scrub \
sea seal search season seat second secret section sector secure security see seed seek seem segment seize \
seldom select self sell senate send senior sense sensitive sentence separate september sequence series serious \
servant serve server service session set settle seven several severe sew sex shade shadow shaft shake shall \
shallow shame shape share shark sharp shatter shave she shed sheep sheer sheet shelf shell shelter shepherd \
shield shift shine ship shirt shock shoe shoot shop shore short shot should shoulder shout shove show shower \
shrink shrug shut shuttle shy sibling sick side siege sigh sight sign signal signature silence silent silk \
silly silver similar simple sin since sing single sink sir sister sit site situate six sixty size skate sketch \
ski skill skin skip skirt skull sky slab slam slap slave sleep sleeve slice slide slight slim slip slope slot \
slow small smart smash smell smile smoke smooth snap snare snatch sneak sneeze sniff snow so soak soap soar \
soccer social society sock socket soda sofa soft software soil solar soldier sole solemn solid solo solution \
solve some somebody somehow someone something sometime somewhat somewhere son song soon sore sorrow sorry \
sort soul sound soup sour source south space spade span spare spark sparkle speak speaker special species \
specific specify specimen spectacle spectrum speech speed spell spend sphere spice spider spill spin spine \
spirit spit spite splash split spoil spoke sponsor spoon sport spot spouse spray spread spring sprint spy \
squad square squeeze squirrel stab stable stack stadium staff stage stain stair stake stale stalk stall stamp \
stand standard star stare start starve state statement static station statistic statue status stay steady steak \
steal steam steel steep steer stem step stereo stern stick sticky stiff still stimulate sting stink stir stitch \
stock stomach stone stool stoop stop storage store storm story stout stove straight strain strand strange \
strap straw strawberry stray streak stream street strength stress stretch strict stride strike string strip \
stripe strive stroke stroll strong structure struggle stubborn stuck student studio study stuff stumble stump \
stun stupid sturdy style subject submit subscribe subsequent substance substantial substitute subtle subtract \
suburb succeed success such suck sudden suffer sufficient sugar suggest suit suite sulfur sum summary summer \
summit sun sunday sunny super superb superior supermarket supervise supper supply support suppose supreme sure \
surface surge surgeon surgery surplus surprise surrender surround survey survive suspect suspend sustain \
swallow swamp swan swap swarm sway swear sweat sweep sweet swell swift swim swing switch sword symbol \
sympathy symptom sync syndrome syntax system \
table tablet tackle tag tail tailor take tale talent talk tall tame tan tank tap tape target tariff task taste \
tax taxi tea teach teacher team tear tease tech technical technique technology tedious teen teeth telephone \
telescope television tell temper temperature temple temporary tempt ten tenant tend tender tennis tense tent \
tenth term terminal terrace terrible terrific territory terror test text texture than thank that the theater \
theft their them theme themselves then theory therapy there therefore thermal these they thick thief thigh \
thin thing think third thirst thirteen thirty this thorn thorough those though thought thousand thread threat \
three threshold thrift thrill thrive throat throne through throughout throw thrust thumb thunder thursday \
thus tick ticket tide tidy tie tiger tight tile till tilt timber time timid tin tiny tip tire tissue title to \
toast tobacco today toe together toilet token tolerate toll tomato tomorrow ton tone tongue tonight too tool \
tooth top topic torch torment tornado torrent tortoise toss total touch tough tour tourist tournament toward \
towel tower town toxic toy trace track tract trade tradition traffic tragedy trail train trait traitor tram \
tramp transaction transfer transform transit translate transmit transparent transport trap trash trauma travel \
tray tread treasure treat treaty tree tremble tremendous trench trend trial triangle tribe tribute trick \
trigger trim trinity trio trip triumph trivial troop trophy tropical trouble trough trouser trout truck true \
truly trumpet trunk trust truth try tub tube tuck tuesday tuft tug tulip tumble tumor tuna tune tunnel turban \
turf turkey turmoil turn turtle tutor twelve twenty twice twig twilight twin twist two type typical tyrant \
ugly ultimate umbrella unable unanimous uncle uncover under undergo undergraduate underground underline \
undermine understand undertake undo uneasy unequal unexpected unfair unfold unfortunate unhappy uniform unify \
union unique unit unite unity universal universe university unjust unknown unless unlike unlikely unlimited \
unload unlock unnecessary unpack unpleasant unplug unreal unrelated unsafe unseen unstable until unusual \
unveil unwilling up update upgrade uphold upon upper upright uproar upset upside upstairs upward urban urge \
urgent us usage use useful user usual utility utilize utmost utter \
vacant vacation vaccine vacuum vague vain valid valley valuable value valve van vanish vanity vapor variable \
variant variation variety various vary vase vast vault vegetable vehicle veil vein velocity velvet vendor \
venture venue verb verbal verdict verify versatile verse version versus vertical very vessel vest veteran \
veto via viable vibrant vice victim victory video view vigor village villain vine vinegar vintage violate \
violence violent violet violin virgin virtual virtue virus visa visible vision visit visitor visual vital \
vitamin vivid vocal vocation voice void volcano volley volt volume voluntary volunteer vote voter vow vowel \
voyage vulgar vulnerable \
wade wafer wag wage wagon waist wait waiter wake walk wall wallet walnut wander want war ward warehouse warm \
warn warrant warrior wary wash wasp waste watch water waterfall watt wave wax way we weak wealth weapon wear \
weary weather weave web wedding wedge wednesday weed week weekend weekly weep weigh weight weird welcome weld \
welfare well west western wet whale wharf what whatever wheat wheel when whenever where whereas wherever \
whether which while whim whine whip whirl whisk whisper whistle white who whoever whole whom whose why wicked \
wide widow width wife wild wilderness wildlife will willing willow win wince winch wind window wine wing wink \
winner winter wipe wire wisdom wise wish wit witch with withdraw wither within without witness wizard wobble \
woe wolf woman wonder wood wooden wool word work worker world worm worry worse worship worst worth worthy \
would wound wrap wrath wreak wreath wreck wrench wrest wrestle wretch wring wrinkle wrist write writer wrong \
wrote \
yacht yam yank yard yarn yawn year yearly yearn yeast yell yellow yelp yes yesterday yet yield yoga yoke yolk \
young youth \
zeal zebra zero zest zig zinc zip zone zoo zoom";

const CUSTOM_KEY: &str = "custom_words";

/// Words in `text`: runs of Unicode alphanumeric characters.
fn count_words(text: &str) -> usize {
    let (mut n, mut inside) = (0, false);
    for c in text.chars() {
        let letter = c.is_alphanumeric();
        n += usize::from(letter && !inside);
        inside = letter;
    }
    n
}

/// Optimal String Alignment (Damerau-Levenshtein) distance with stack-only buffers.
fn damerau_levenshtein(a: &[u8], b: &[u8]) -> usize {
    const MAX: usize = 32;
    let (m, n) = (a.len(), b.len());
    if m > MAX || n > MAX || m.abs_diff(n) > 2 {
        return usize::MAX;
    }
    let mut prev2 = [0u8; MAX + 1];
    let mut prev1 = [0u8; MAX + 1];
    let mut curr = [0u8; MAX + 1];
    for (j, slot) in prev1.iter_mut().enumerate().take(n + 1) {
        *slot = j as u8;
    }
    for i in 1..=m {
        curr[0] = i as u8;
        for j in 1..=n {
            let cost = u8::from(a[i - 1] != b[j - 1]);
            let mut best = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            curr[j] = best;
        }
        prev2[..=n].copy_from_slice(&prev1[..=n]);
        prev1[..=n].copy_from_slice(&curr[..=n]);
    }
    usize::from(prev1[n])
}

/// Close dictionary words within Damerau-Levenshtein distance <= 2.
fn suggestions(word: &str, custom: &HashSet<String>) -> Vec<String> {
    let lower = word.to_lowercase();
    let needle = lower.as_bytes();
    let mut scored: Vec<(usize, usize, &str)> = Vec::new();
    for w in DICTIONARY.split_whitespace() {
        let d = damerau_levenshtein(needle, w.as_bytes());
        if d <= 2 {
            scored.push((d, w.len().abs_diff(needle.len()), w));
        }
    }
    for w in custom {
        let d = damerau_levenshtein(needle, w.as_bytes());
        if d <= 2 {
            scored.push((d, w.len().abs_diff(needle.len()), w.as_str()));
        }
    }
    scored.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    scored.dedup_by(|a, b| a.2 == b.2);
    scored.into_iter().take(5).map(|(_, _, w)| w.to_owned()).collect()
}

fn is_proper_or_acronym(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_uppercase() {
        return false;
    }
    let mut has_rest = false;
    let mut all_upper = true;
    let mut all_lower = true;
    for c in chars {
        if !c.is_alphabetic() {
            continue;
        }
        has_rest = true;
        all_upper &= c.is_uppercase();
        all_lower &= c.is_lowercase();
    }
    has_rest && (all_upper || all_lower)
}

fn stems_to_known(lower: &str, set: &HashSet<&'static str>) -> bool {
    if set.contains(lower) {
        return true;
    }
    // Common English inflectional & derivational suffixes.
    for suffix in ["ing", "ed", "es", "s", "er", "est", "ly", "ness", "ment", "tion", "able", "ful", "less", "al", "ive"] {
        if let Some(stem) = lower.strip_suffix(suffix) {
            if stem.len() >= 2 && set.contains(stem) {
                return true;
            }
            if stem.len() >= 2 {
                let with_e = format!("{stem}e");
                if set.contains(with_e.as_str()) {
                    return true;
                }
            }
            // Doubled final consonant (e.g. running -> run, stopped -> stop).
            let bytes = stem.as_bytes();
            if bytes.len() >= 3 && bytes[bytes.len() - 1] == bytes[bytes.len() - 2] {
                if set.contains(&stem[..stem.len() - 1]) {
                    return true;
                }
            }
            // -ies / -ied / -ier -> -y (e.g. stories -> story, carried -> carry).
            if let Some(y_stem) = stem.strip_suffix('i') {
                if y_stem.len() >= 2 {
                    let with_y = format!("{y_stem}y");
                    if set.contains(with_y.as_str()) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[derive(Default)]
pub struct WordTools {
    words: Option<HashSet<&'static str>>,
}

impl WordTools {
    fn dict(&mut self) -> &HashSet<&'static str> {
        self.words.get_or_insert_with(|| DICTIONARY.split_whitespace().collect())
    }

    fn load_custom(cx: &mut Context) -> HashSet<String> {
        cx.get(CUSTOM_KEY)
            .map(|raw| raw.lines().map(str::trim).filter(|w| !w.is_empty()).map(str::to_lowercase).collect())
            .unwrap_or_default()
    }
}

impl Extension for WordTools {
    fn command(&mut self, id: &str, input: &str, cx: &mut Context) -> CommandResult {
        match id {
            "add-word" => {
                let word = input.trim().to_lowercase();
                if word.is_empty() || word.len() > 64 || !word.chars().all(|c| c.is_alphabetic() || c == '\'' || c == '-')
                {
                    return CommandResult::Message("Select a single word to add to the dictionary.".into());
                }
                let mut custom = Self::load_custom(cx);
                if !custom.insert(word.clone()) {
                    return CommandResult::Message(format!("`{word}` is already in your custom dictionary."));
                }
                let mut sorted: Vec<String> = custom.into_iter().collect();
                sorted.sort();
                let joined = sorted.join("\n");
                if cx.set(CUSTOM_KEY, &joined) {
                    CommandResult::Message(format!("Added `{word}` to custom dictionary ({} words).", sorted.len()))
                } else {
                    CommandResult::Error(Error::new("could not save custom dictionary"))
                }
            }
            "clear-dictionary" => {
                cx.remove(CUSTOM_KEY);
                CommandResult::Message("Cleared custom dictionary.".into())
            }
            other => CommandResult::Error(Error::new(format!("unknown command `{other}`"))),
        }
    }

    fn complete(&mut self, _provider: &str, prefix: &str, line: &str, _cx: &mut Context) -> Vec<Completion> {
        let p = prefix.to_lowercase();
        if p.len() < 2 {
            return Vec::new();
        }
        let mut items: BTreeMap<String, &'static str> = BTreeMap::new();
        for w in DICTIONARY.split_whitespace() {
            if w.starts_with(&p) && w != p {
                items.insert(w.to_owned(), "dictionary");
            }
        }
        for token in line.split(|c: char| !c.is_alphanumeric()) {
            if token.len() > p.len() && token.to_lowercase().starts_with(&p) {
                items.insert(token.to_owned(), "document");
            }
        }
        items
            .into_iter()
            .take(20)
            .map(|(label, src)| Completion { label, detail: Some(src.to_owned()) })
            .collect()
    }

    fn spell(&mut self, _provider: &str, words: &[&str], cx: &mut Context) -> Vec<Misspelling> {
        let custom = Self::load_custom(cx);
        let dict = self.dict();
        let mut out = Vec::new();
        for &w in words {
            if is_proper_or_acronym(w) {
                continue;
            }
            let lower = w.to_lowercase();
            if custom.contains(&lower) || stems_to_known(&lower, dict) {
                continue;
            }
            out.push(Misspelling { word: w.to_owned(), suggestions: suggestions(w, &custom) });
        }
        out
    }

    fn status_rich(&mut self, _provider: &str, text: &str, _cx: &mut Context) -> Option<Status> {
        let n = count_words(text);
        let lines = text.lines().count();
        let chars = text.chars().count();
        let mins = (n + 199) / 200;
        let label = format!("{n} word{}", if n == 1 { "" } else { "s" });
        let tip = if n == 0 {
            format!("{lines} lines · {chars} chars")
        } else {
            format!("{label} · {lines} lines · {chars} chars · ~{mins} min read")
        };
        Some(Status::text(label).with_tooltip(tip))
    }

    fn outline(&mut self, _provider: &str, text: &str, _cx: &mut Context) -> Vec<OutlineItem> {
        let mut fence: Option<(u8, usize)> = None;
        let mut items = Vec::new();
        let mut prev_line: Option<(u32, &str)> = None;
        for (i, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if let Some((fch, flen)) = fence {
                let run = trimmed.bytes().take_while(|&b| b == fch).count();
                if run >= flen && trimmed[run..].trim().is_empty() {
                    fence = None;
                }
                prev_line = None;
                continue;
            }
            if let Some(&first) = trimmed.as_bytes().first().filter(|&&b| b == b'`' || b == b'~') {
                let run = trimmed.bytes().take_while(|&b| b == first).count();
                if run >= 3 && (first == b'~' || !trimmed[run..].contains('`')) {
                    fence = Some((first, run));
                    prev_line = None;
                    continue;
                }
            }
            let hashes = line.bytes().take_while(|b| *b == b'#').count();
            if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
                let mut title = line[hashes..].trim();
                let stripped = title.trim_end_matches('#');
                if stripped.len() < title.len() && (stripped.is_empty() || stripped.ends_with(char::is_whitespace)) {
                    title = stripped.trim_end();
                }
                items.push(OutlineItem { line: i as u32 + 1, level: hashes as u8, title: title.to_owned() });
                prev_line = None;
                continue;
            }
            let t = line.trim();
            if let Some((prev_no, prev_text)) = prev_line {
                if t.len() >= 2 && t.bytes().all(|b| b == b'=') {
                    items.push(OutlineItem { line: prev_no, level: 1, title: prev_text.to_owned() });
                    prev_line = None;
                    continue;
                }
                if t.len() >= 2 && t.bytes().all(|b| b == b'-') {
                    items.push(OutlineItem { line: prev_no, level: 2, title: prev_text.to_owned() });
                    prev_line = None;
                    continue;
                }
            }
            prev_line = if t.is_empty() { None } else { Some((i as u32 + 1, t)) };
        }
        items
    }
}

drin_ext::export!(WordTools);

#[cfg(test)]
mod tests {
    use super::*;
    use drin_ext::testing;

    #[test]
    fn completes_spells_counts_and_outlines() {
        let mut h = testing::host();
        let mut w = WordTools::default();
        let line_labels: Vec<String> = w
            .complete("words", "zzz", "zzzalpha zzzbeta zzz", &mut h.context())
            .into_iter()
            .map(|c| c.label)
            .collect();
        assert_eq!(line_labels, ["zzzalpha", "zzzbeta"]);
        assert!(w.complete("words", "wh", "wh", &mut h.context()).iter().any(|c| c.label == "what" && c.detail.as_deref() == Some("dictionary")));
        assert!(w.complete("words", "w", "w", &mut h.context()).is_empty(), "one letter is too short");
        let bad = w.spell(
            "dictionary",
            &["the", "running", "teh", "hte", "pckage", "recieve", "Paris", "NASA", "zzzzzz"],
            &mut h.context(),
        );
        assert_eq!(
            bad.iter().map(|m| m.word.as_str()).collect::<Vec<_>>(),
            ["teh", "hte", "pckage", "recieve", "zzzzzz"]
        );
        assert!(bad[0].suggestions.contains(&"the".to_owned()), "{:?}", bad[0].suggestions);
        assert!(bad[2].suggestions.contains(&"package".to_owned()), "{:?}", bad[2].suggestions);
        assert!(bad[3].suggestions.contains(&"receive".to_owned()), "{:?}", bad[3].suggestions);
        assert!(bad[4].suggestions.is_empty());

        // Custom dictionary add/clear
        assert!(matches!(w.command("add-word", "drinlang", &mut h.context()), CommandResult::Message(_)));
        assert!(w.spell("dictionary", &["drinlang"], &mut h.context()).is_empty());
        assert!(matches!(w.command("clear-dictionary", "", &mut h.context()), CommandResult::Message(_)));
        assert_eq!(w.spell("dictionary", &["drinlang"], &mut h.context()).len(), 1);

        let st = w.status_rich("count", "one two, three", &mut h.context()).unwrap();
        assert_eq!(st.text, "3 words");
        assert!(st.tooltip.unwrap().contains("min read"));
        assert_eq!(w.status_rich("count", "solo", &mut h.context()).unwrap().text, "1 word");

        let o = w.outline(
            "headings",
            "# A ##\ntext\n```\n# not a heading\n```\n~~~sql\n# also not\n~~~\ninline ```code``` here\n## B\n### C#\n#nospace\nSetext\n------\n",
            &mut h.context(),
        );
        assert_eq!(
            o,
            [
                OutlineItem { line: 1, level: 1, title: "A".into() },
                OutlineItem { line: 10, level: 2, title: "B".into() },
                OutlineItem { line: 11, level: 3, title: "C#".into() },
                OutlineItem { line: 13, level: 2, title: "Setext".into() },
            ]
        );
    }

    #[test]
    fn dictionary_has_no_duplicates() {
        let mut seen = HashSet::new();
        for w in DICTIONARY.split_whitespace() {
            assert!(seen.insert(w), "duplicate dictionary entry `{w}`");
        }
    }
}
