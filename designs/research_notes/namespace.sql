-- From repository root: sqlite3 :memory: < designs/research_notes/namespace.sql
-- Replicate the examples in namespace.md. Fixture IDs double as live slugs.
.bail on
.headers on
.mode column
CREATE TEMP TABLE entry (
    id TEXT PRIMARY KEY, kind TEXT, domain TEXT, readable INTEGER DEFAULT 1
);
INSERT INTO entry (id, kind, domain) VALUES
    ('northwind-energy', 'Entity', 'energy'),
    ('factorial-energy', 'Entity', 'energy'),
    ('quantumscape', 'Entity', 'energy'),
    ('batteries', 'Concept', 'energy'),
    ('solid-state-battery', 'Concept', 'energy'),
    ('lfp-battery', 'Concept', 'energy'),
    ('transport', 'Concept', 'energy'),
    ('notes', 'Summary', NULL);

-- Synthetic commit 54 removes just one relation.
CREATE TEMP TABLE edge (
    src TEXT, verb TEXT, dst TEXT, since INTEGER DEFAULT 40, until INTEGER,
    PRIMARY KEY (src, verb, dst, since)
);
INSERT INTO edge (src, verb, dst, until) VALUES
    ('factorial-energy', 'works_with', 'northwind-energy', NULL),
    ('northwind-energy', 'works_with', 'quantumscape', NULL),
    ('factorial-energy', 'develops', 'solid-state-battery', NULL),
    ('quantumscape', 'develops', 'solid-state-battery', 54),
    ('factorial-energy', 'develops', 'lfp-battery', NULL),
    ('factorial-energy', 'in_topic', 'batteries', NULL),
    ('quantumscape', 'in_topic', 'batteries', NULL),
    ('quantumscape', 'in_topic', 'transport', NULL),
    ('solid-state-battery', 'in_topic', 'batteries', NULL),
    ('lfp-battery', 'in_topic', 'batteries', NULL);

-- In this fixture, all entry versions exist throughout. Visibility applies now.
CREATE TEMP VIEW visible AS SELECT * FROM entry WHERE readable;
CREATE TEMP VIEW arcs AS
    SELECT src, verb, dst, since, until FROM edge
    JOIN visible s ON src=s.id JOIN visible t ON dst=t.id
    UNION ALL
    SELECT dst, verb, src, since, until FROM edge
    JOIN visible s ON src=s.id JOIN visible t ON dst=t.id WHERE verb='works_with';

-- One row per (entry, bound field, value). Relations can also shift focus.
CREATE TEMP VIEW fact(id, field, value, since, until, link) AS
    SELECT id, 'kind', kind, 1, NULL, 0 FROM visible
    UNION ALL SELECT id, 'property.domain', domain, 1, NULL, 0 FROM visible
        WHERE domain IS NOT NULL
    UNION ALL SELECT id, 'property.develops', 'lfp-battery', 1, NULL, 0 FROM visible WHERE id='notes'
    UNION ALL SELECT src, 'outgoing.'||verb, dst, since, until, 1 FROM arcs
    UNION ALL SELECT dst, 'incoming.'||verb, src, since, until, 1 FROM arcs;

-- Each pair [field,value] refines. [field,null] follows a relation.
-- NULL is an experiment convention only. See namespace.md for typed requests.
CREATE TEMP TABLE request (name TEXT PRIMARY KEY, at_seq INTEGER, steps TEXT);
INSERT INTO request VALUES
    ('root', 53, '[]'),
    ('energy', 53, '[["property.domain","energy"]]'),
    ('batteries', 53, '[["property.domain","energy"],["outgoing.in_topic","batteries"]]'),
    ('transport', 53, '[["property.domain","energy"],["outgoing.in_topic","transport"]]'),
    ('partners', 53, '[["outgoing.works_with","northwind-energy"]]'),
    ('developers', 53, '[["outgoing.works_with","northwind-energy"],
                         ["outgoing.develops","solid-state-battery"]]'),
    ('reordered', 53, '[["outgoing.develops","solid-state-battery"],
                        ["outgoing.works_with","northwind-energy"]]'),
    ('lfp', 53, '[["outgoing.works_with","northwind-energy"],["outgoing.develops","lfp-battery"]]'),
    ('technology', 53, '[["outgoing.works_with","northwind-energy"],["outgoing.develops",null]]'),
    ('return', 53, '[["outgoing.works_with","northwind-energy"],
                     ["outgoing.develops",null],["incoming.develops",null]]'),
    ('filter_first', 53, '[["kind","Entity"],["outgoing.develops",null]]'),
    ('follow_first', 53, '[["outgoing.develops",null],["kind","Entity"]]'),
    ('scalar', 53, '[["property.develops","lfp-battery"]]'),
    ('unknown', 53, '[["outgoing.in_topic","unknown-topic"]]');

INSERT INTO request SELECT 'later',54,steps FROM request WHERE name='developers';
INSERT INTO request VALUES
    ('topic_first', 53, '[["outgoing.in_topic","batteries"],["property.domain","energy"]]'),
    ('inside', 53, '[["property.domain","energy"],["outgoing.in_topic","batteries"],
                     ["outgoing.works_with","northwind-energy"]]'),
    ('inside_tech', 53, '[["property.domain","energy"],["outgoing.in_topic","batteries"],
                          ["outgoing.works_with","northwind-energy"],["outgoing.develops",null]]');

-- A narrow parser for the worked example only. Inputs are complete selections
-- with simple slugs. Each component binds independently, without inspecting the next one.
CREATE TEMP TABLE guide (pos INTEGER PRIMARY KEY, field TEXT UNIQUE);
INSERT INTO guide VALUES (0,'property.domain'), (1,'outgoing.in_topic');
CREATE TEMP TABLE short_name (token TEXT PRIMARY KEY, field TEXT UNIQUE);
INSERT INTO short_name VALUES ('domain','property.domain'), ('topic','outgoing.in_topic'),
    ('works_with','outgoing.works_with'), ('develops','outgoing.develops'),
    ('developed_by','incoming.develops');
INSERT INTO request VALUES ('inside_reverse',53,
    '[["property.domain","energy"],["outgoing.in_topic","batteries"],
      ["outgoing.works_with","northwind-energy"],["outgoing.develops",null],
      ["incoming.develops","quantumscape"]]');
INSERT INTO request VALUES
    ('both',53,'[["outgoing.in_topic","batteries"],["outgoing.in_topic","transport"]]'),
    ('both_reverse',53,'[["outgoing.in_topic","transport"],["outgoing.in_topic","batteries"]]'),
    ('same',53,'[["outgoing.in_topic","batteries"],["outgoing.in_topic","batteries"]]'),
    ('both_tech',53,'[["outgoing.develops","lfp-battery"],
                     ["outgoing.develops","solid-state-battery"]]'),
    ('lfp_after',53,'[["outgoing.develops","lfp-battery"],["outgoing.develops",null]]'),
    ('battery_only',53,'[["outgoing.in_topic","batteries"]]');
CREATE TEMP TABLE sample (name TEXT PRIMARY KEY, expected TEXT, path TEXT);
INSERT INTO sample VALUES
    ('cd_both','both','topic=batteries/topic=transport/'),
    ('cd_both_reverse','both_reverse','topic=transport/topic=batteries/'),
    ('cd_same','same','topic=batteries/topic=batteries/'),
    ('cd_both_tech','both_tech','develops=lfp-battery/develops=solid-state-battery/'),
    ('cd_lfp_after','lfp_after','develops=lfp-battery/develops/'),
    ('cd_battery_only','battery_only','topic=batteries/'),
    ('cd_reordered','topic_first','topic=batteries/domain=energy/'),
    ('cd_before','filter_first','kind=Entity/develops/'),
    ('cd_after','follow_first','develops/kind=Entity/'),
    ('cd_property','scalar','property:develops=lfp-battery/'),
    ('cd_energy','energy','energy/'),
    ('cd_batteries','batteries','energy/batteries/'),
    ('cd_fields','batteries','domain=energy/topic=batteries/'),
    ('cd_qualified','batteries','property:domain=energy/outgoing:in_topic=batteries/'),
    ('cd_transport','transport','energy/transport/'),
    ('cd_reverse','inside_reverse',
        'energy/batteries/works_with=northwind-energy/develops/developed_by=quantumscape/'),
    ('cd_partners','inside','energy/batteries/works_with=northwind-energy/'),
    ('cd_tech','inside_tech',
        'energy/batteries/works_with=northwind-energy/develops/'),
    ('cd_partner_tech','inside_partner_tech',
        'energy/batteries/works_with=northwind-energy/develops=lfp-battery/develops/'),
    ('cd_lfp','inside_lfp',
        'energy/batteries/works_with=northwind-energy/develops=lfp-battery/'),
    ('cd_developers','inside_developers',
        'energy/batteries/works_with=northwind-energy/develops=solid-state-battery/');
INSERT INTO request SELECT 'inside_lfp',at_seq,
    json_insert(steps,'$[#]',json_array('outgoing.develops','lfp-battery'))
    FROM request WHERE name='inside';
INSERT INTO request SELECT 'inside_partner_tech',at_seq,
    json_insert(steps,'$[#]',json_array('outgoing.develops',NULL)) FROM request WHERE name='inside_lfp';
INSERT INTO request SELECT 'inside_developers',at_seq,
    json_insert(steps,'$[#]',json_array('outgoing.develops','solid-state-battery'))
    FROM request WHERE name='inside';

-- A NULL expectation requires the parser to reject the path.
INSERT INTO sample VALUES
    ('bare_scalar',NULL,'domain/'),
    ('unbound_after_hop',NULL,'develops/lfp-battery/'),
    ('extra_separator',NULL,'topic=batteries=transport/'),
    ('unknown_namespace',NULL,'bogus:domain=energy/'),
    ('conflicting_scalar',NULL,'domain=energy/property:domain=materials/'),
    ('excess_hops',NULL,'develops/developed_by/develops/developed_by/develops/');

-- Repeating a filter consumes the budget even when all copies bind identically.
WITH RECURSIVE repeated(n,path) AS (
    SELECT 1,'domain=energy/' UNION ALL
    SELECT n+1,path||'domain=energy/' FROM repeated WHERE n<9
)
INSERT INTO sample SELECT 'filters_'||n,iif(n=8,'max_filters',NULL),path
    FROM repeated WHERE n>=8;
INSERT INTO sample VALUES ('hops_4','max_hops','develops/developed_by/develops/developed_by/');

-- Tokenize first. Recognizing a field never consults visible entries or edges.
CREATE TEMP VIEW token AS
    WITH parts AS (
        SELECT s.name,j.key AS pos,j.value AS component,instr(j.value,'=') AS eq
        FROM sample s, json_each('['||replace(json_quote(trim(s.path,'/')),'/','","')||']') j
    ), split AS (
        SELECT *, CASE WHEN eq THEN substr(component,1,eq-1) ELSE component END AS key,
               CASE WHEN eq THEN substr(component,eq+1) END AS arg FROM parts
    )
    SELECT p.name,p.pos,p.component,p.eq,p.arg,
           CASE WHEN p.key='kind' THEN 'kind'
                WHEN p.key GLOB 'property:?*' OR p.key GLOB 'outgoing:?*'
                  OR p.key GLOB 'incoming:?*' THEN replace(p.key,':','.')
                ELSE f.field END AS field
    FROM split p LEFT JOIN short_name f ON f.token=p.key;
WITH RECURSIVE parse(name,pos,steps,filters,hops,run_start) AS (
    SELECT name,0,'[]',0,0,0 FROM sample
    UNION ALL
    SELECT p.name,p.pos+1,json_insert(p.steps,'$[#]',json_array(t.field,t.arg)),
           p.filters+(t.eq>0),p.hops+(t.eq=0),iif(t.eq=0,p.pos+1,p.run_start)
    FROM parse p JOIN token t USING(name,pos)
    WHERE t.field IS NOT NULL AND
        ((t.eq>0 AND p.filters<8 AND t.arg<>'' AND instr(t.arg,'=')=0
          AND (t.field LIKE 'outgoing.%' OR t.field LIKE 'incoming.%' OR NOT EXISTS (
              SELECT 1 FROM json_each(p.steps) j WHERE j.key>=p.run_start
              AND (j.value ->> 0)=t.field AND (j.value ->> 1)<>t.arg)))
         OR (t.eq=0 AND p.hops<4 AND (t.field LIKE 'outgoing.%' OR t.field LIKE 'incoming.%')))
    UNION ALL
    SELECT p.name,p.pos+1,json_insert(p.steps,'$[#]',json_array(g.field,t.component)),
           p.filters+1,p.hops,p.run_start
    FROM parse p JOIN token t USING(name,pos) JOIN guide g
      ON g.pos=(SELECT count(DISTINCT j.value ->> 0) FROM json_each(p.steps) j)
    WHERE t.eq=0 AND p.filters<8 AND t.field IS NULL AND instr(t.component,':')=0 AND NOT EXISTS (
        SELECT 1 FROM json_each(p.steps) j LEFT JOIN guide k ON k.field=(j.value ->> 0)
        WHERE k.field IS NULL OR k.pos>=g.pos OR (j.value ->> 1) IS NULL)
)
INSERT INTO request SELECT name,53,steps FROM parse p
    WHERE NOT EXISTS (SELECT 1 FROM token t WHERE t.name=p.name AND t.pos=p.pos);
INSERT INTO request SELECT name||'_later',54,steps FROM request
    WHERE name IN ('cd_partners','cd_developers','cd_tech');

-- Compare the parsed boundary paths with independent step arrays.
INSERT INTO request VALUES
    ('max_filters',53,(SELECT json_group_array(json_array('property.domain','energy'))
                       FROM json_each('[1,2,3,4,5,6,7,8]'))),
    ('max_hops',53,'[["outgoing.develops",null],["incoming.develops",null],
                     ["outgoing.develops",null],["incoming.develops",null]]');

CREATE TEMP VIEW step AS
    SELECT r.name, j.key AS pos, j.value ->> 0 AS field, j.value ->> 1 AS arg
    FROM request r, json_each(r.steps) j;

CREATE TEMP VIEW usage AS
    SELECT r.name,count(s.arg) AS filters,count(s.pos)-count(s.arg) AS hops,
           coalesce(max(s.pos) FILTER (WHERE s.arg IS NULL),-1) AS last_hop
    FROM request r LEFT JOIN step s USING(name) GROUP BY r.name;

-- One evaluator for ALL requests, including the unfiltered listing. UNION
-- collapses converging paths at the same position. Every step consumes input.
CREATE TEMP VIEW member AS
    WITH RECURSIVE reach(name, at_seq, pos, id) AS (
        SELECT r.name, r.at_seq, 0, e.id FROM request r CROSS JOIN visible e
        UNION
        SELECT p.name, p.at_seq, p.pos+1, CASE WHEN s.arg IS NULL THEN f.value ELSE p.id END
        FROM reach p JOIN step s ON s.name=p.name AND s.pos=p.pos
        JOIN fact f ON f.id=p.id AND f.field=s.field
        WHERE f.since<=p.at_seq AND (f.until IS NULL OR f.until>p.at_seq)
          AND (s.arg=f.value OR (s.arg IS NULL AND f.link))
    )
    SELECT p.name, p.at_seq, p.id FROM reach p JOIN request r USING(name)
    WHERE p.pos=json_array_length(r.steps);

CREATE TEMP VIEW available AS
    SELECT m.name, m.id, f.field, f.value, f.link FROM member m JOIN fact f USING(id)
    WHERE f.since<=m.at_seq AND (f.until IS NULL OR f.until>m.at_seq);
CREATE TEMP VIEW choices AS
    SELECT a.name, a.field, a.value, count(DISTINCT a.id) AS n,
           count(DISTINCT a.id)<totals.n AS narrows
    FROM available a JOIN (SELECT name,count(*) n FROM member GROUP BY name) totals USING(name)
    JOIN usage u USING(name)
    WHERE a.link OR NOT EXISTS (
        SELECT 1 FROM step s WHERE s.name=a.name AND s.pos>u.last_hop AND s.field=a.field)
    GROUP BY a.name, a.field, a.value;

-- A bounded layout for ordinary enumeration. The two levels use existing facts.
-- A visible member with no visible grouping value is still reachable.
-- Only a complete prefix of the grouping fields can generate the next level.
CREATE TEMP VIEW layout AS
    SELECT r.name,g.field FROM usage r JOIN guide g
      ON g.pos=(SELECT count(DISTINCT field) FROM step WHERE name=r.name)
    WHERE r.filters<8 AND NOT EXISTS (
        SELECT 1 FROM step s LEFT JOIN guide k USING(field)
        WHERE s.name=r.name AND (s.arg IS NULL OR k.pos IS NULL OR k.pos>=g.pos)
    );
CREATE TEMP VIEW listing AS
    SELECT DISTINCT a.name, a.value||'/' AS child FROM available a JOIN layout USING(name,field)
    UNION ALL
    SELECT m.name, m.id||'.md' FROM member m WHERE NOT EXISTS (
        SELECT 1 FROM available a JOIN layout USING(name,field)
        WHERE a.name=m.name AND a.id=m.id
    );
-- Discovery enumerates possible components. The actual relation path returns only targets.
CREATE TEMP VIEW field_listing AS
    SELECT c.name,c.field,coalesce(f.token,replace(c.field,'.',':'))||'='||c.value AS child
    FROM choices c JOIN usage u USING(name) LEFT JOIN short_name f ON f.field=c.field
    WHERE u.filters<8
    UNION
    SELECT c.name,c.field,coalesce(f.token,replace(c.field,'.',':')) FROM choices c JOIN usage u USING(name)
    LEFT JOIN short_name f ON f.field=c.field
    WHERE u.hops<4 AND (c.field LIKE 'outgoing.%' OR c.field LIKE 'incoming.%');
.print 'Partner actions at c53'
SELECT child FROM field_listing WHERE name='cd_partners' AND field='outgoing.develops' ORDER BY child;
.print 'Conjunction, traversal and two parents'
SELECT name,id FROM member WHERE name IN ('cd_both','cd_both_reverse','cd_before','cd_after',
    'cd_both_tech','cd_lfp_after') ORDER BY name,id;
.print 'Ordinary enumeration'
SELECT name,child FROM listing WHERE name IN ('root','energy','batteries') ORDER BY name,child;
.print 'Values of develops among partners at c53'
SELECT value,n,narrows FROM choices WHERE name='cd_partners' AND field='outgoing.develops' ORDER BY value;
.print 'Selected entry IDs'
SELECT name,id FROM member WHERE name IN
    ('cd_lfp','cd_developers','cd_developers_later','cd_tech','cd_tech_later') ORDER BY name,id;

-- Each assertion aborts the script on a false or missing answer.
CREATE TEMP TABLE checked (test TEXT PRIMARY KEY, ok INTEGER NOT NULL CHECK (ok=1));
INSERT INTO checked VALUES
    ('all shell paths bind to the structured steps', (SELECT count(*)=(SELECT count(expected) FROM sample) FROM sample s
        JOIN request p ON p.name=s.name JOIN request q ON q.name=s.expected
        WHERE p.at_seq=q.at_seq AND json(p.steps)=json(q.steps))),
    ('invalid paths do not bind', NOT EXISTS (SELECT 1 FROM sample s JOIN request r USING(name)
        WHERE s.expected IS NULL)),
    ('bound scalar is absent from discovery', NOT EXISTS (SELECT 1 FROM field_listing
        WHERE name='cd_partners' AND field='property.domain')),
    ('hop resets scalar eligibility', (SELECT count(*)=1 AND min(child)='domain=energy'
        FROM field_listing WHERE name='cd_tech' AND field='property.domain')),
    ('used relation still offers both actions', (SELECT count(*)=2 FROM field_listing
        WHERE name='cd_partners' AND field='outgoing.works_with'
        AND child IN ('works_with','works_with=northwind-energy'))),
    ('filter limit stops grouping but keeps members', (SELECT count(*)=7 AND min(child LIKE '%.md')=1
        FROM listing WHERE name='filters_8')),
    ('filter limit keeps only traversal', (SELECT count(*)=1 AND min(child)='develops'
        FROM field_listing WHERE name='filters_8' AND field='outgoing.develops')
        AND (SELECT count(*)=2 FROM choices WHERE name='filters_8' AND field='outgoing.develops')),
    ('hop limit keeps only conditions', (SELECT count(*)=2 AND min(child LIKE 'develops=%')=1
        FROM field_listing WHERE name='hops_4' AND field='outgoing.develops')),
    ('discovery emits reusable conditions and traversal', (SELECT count(*)=3 FROM field_listing
        WHERE name='cd_partners' AND field='outgoing.develops' AND child IN
        ('develops','develops=lfp-battery','develops=solid-state-battery'))),
    ('AND on two parents in either order returns one file per path', (SELECT count(*)=2
        AND count(DISTINCT name)=2 AND min(child)='quantumscape.md' AND max(child)=min(child)
        FROM listing WHERE name IN ('cd_both','cd_both_reverse'))),
    ('topic alone never backtracks to domain', (SELECT count(*)=4 AND min(child LIKE '%.md')=1
        FROM listing WHERE name='cd_battery_only')),
    ('explicit layout conditions commute', NOT EXISTS (SELECT id FROM member
        WHERE name IN ('cd_reordered','cd_fields') GROUP BY id HAVING count(*)<>2)),
    ('repeating a condition preserves membership', NOT EXISTS (SELECT id FROM member
        WHERE name IN ('cd_same','cd_battery_only') GROUP BY id HAVING count(*)<>2)),
    ('a second topic can narrow the first', (SELECT n=1 AND narrows FROM choices
        WHERE name='cd_battery_only' AND field='outgoing.in_topic' AND value='transport')),
    ('the LFP partner also develops solid-state', (SELECT count(*)=2
        AND min(child)='lfp-battery.md' AND max(child)='solid-state-battery.md'
        FROM listing WHERE name='cd_partner_tech')),
    ('scalar discovery counts partner IDs without offering a hop', (SELECT n=2 AND NOT narrows
        FROM choices WHERE name='partners' AND field='property.domain' AND value='energy')
        AND NOT EXISTS (SELECT 1 FROM field_listing WHERE name='partners' AND child='domain')),
    ('two developments must belong to one company', (SELECT count(*)=1 AND min(id)='factorial-energy'
        FROM member WHERE name='cd_both_tech')),
    ('hop from the filtered company returns all its technologies', (SELECT count(*)=2
        FROM member WHERE name='cd_lfp_after')),
    ('a hop separates filter runs', (SELECT count(*)=2 FROM member WHERE name='cd_before')
        AND NOT EXISTS (SELECT 1 FROM member WHERE name='cd_after')),
    ('same name and slug do not turn a scalar into a link', (SELECT count(*)=1 AND min(id)='notes'
        FROM member WHERE name='cd_property') AND (SELECT count(*)=1 AND min(child)='property:develops=lfp-battery'
        FROM field_listing WHERE name='root' AND field='property.develops')),
    ('scalar fields offer only conditions', (SELECT count(*)=1 AND min(child)='domain=energy'
        FROM field_listing WHERE name='root' AND field='property.domain')),
    ('filter the reached targets by a reverse relation', (SELECT count(*)=1
        AND min(child)='solid-state-battery.md' FROM listing WHERE name='cd_reverse')),
    ('no flat root', (SELECT count(*)=2 FROM listing WHERE name='root')
        AND EXISTS (SELECT 1 FROM listing WHERE name='root' AND child='energy/')),
    ('unclassified file remains', EXISTS (
        SELECT 1 FROM listing WHERE name='root' AND child='notes.md')),
    ('mixed kinds', (SELECT count(DISTINCT kind)=2 FROM member JOIN entry USING(id)
        WHERE name='batteries')),
    ('one ID under two topics', (SELECT count(*)=2 FROM member
        WHERE name IN ('batteries','transport') AND id='quantumscape')),
    ('listing depends on bound steps alone', (SELECT count(*)=5 FROM listing WHERE name='energy')
        AND NOT EXISTS (SELECT child FROM listing WHERE name IN ('energy','cd_energy')
                        GROUP BY child HAVING count(*)<>2)),
    ('layout terms commute', (SELECT count(*)=4 FROM listing WHERE name='batteries')
        AND NOT EXISTS (SELECT child FROM listing WHERE name IN ('batteries','topic_first')
                        GROUP BY child HAVING count(*)<>2)),
    ('both original partners are in scope', (SELECT count(*)=2 FROM member WHERE name='inside')
        AND NOT EXISTS (SELECT id FROM member WHERE name IN ('inside','partners')
                        GROUP BY id HAVING count(*)<>2)),
    ('filter after a topic selects company files', (SELECT count(*)=2 AND
        min(child)='factorial-energy.md' AND max(child)='quantumscape.md'
        FROM listing WHERE name='cd_developers')),
    ('LFP selects only Factorial in the topic', (SELECT count(*)=1 AND min(child)='factorial-energy.md'
        FROM listing WHERE name='cd_lfp')),
    ('solid-state now narrows the same two partners', (SELECT n=1 AND narrows FROM choices
        WHERE name='cd_partners_later' AND field='outgoing.develops' AND value='solid-state-battery')
        AND (SELECT count(*)=1 AND min(id)='factorial-energy' FROM member WHERE name='cd_developers_later')
        AND NOT EXISTS (SELECT id FROM member WHERE name IN ('cd_partners','cd_partners_later')
                        GROUP BY id HAVING count(*)<>2)),
    ('both technologies remain after the correction', NOT EXISTS (
        SELECT child FROM listing WHERE name IN ('cd_tech','cd_tech_later')
        GROUP BY child HAVING count(*)<>2)),
    ('traversal after a topic selects technology files', (SELECT count(*)=2 AND
        min(child)='lfp-battery.md' AND max(child)='solid-state-battery.md'
        FROM listing WHERE name='cd_tech')),
    ('symmetric partners', (SELECT count(*)=2 FROM member WHERE name='partners')),
    ('both filter orders', (SELECT count(*)=2 FROM member WHERE name='developers')
        AND NOT EXISTS (SELECT id FROM member WHERE name IN ('developers','reordered')
                        GROUP BY id HAVING count(*)<>2)),
    ('member check rejects a readable nonmember', (SELECT count(*)=1 AND min(id)='factorial-energy'
        FROM member WHERE name='lfp')),
    ('shared value discoverable', (SELECT n=2 AND NOT narrows FROM choices
        WHERE name='partners' AND field='outgoing.develops' AND value='solid-state-battery')),
    ('proper refinement', (SELECT n=1 AND narrows FROM choices
        WHERE name='partners' AND field='outgoing.develops' AND value='lfp-battery')),
    ('follow deduplicates targets', (SELECT count(*)=2 AND count(DISTINCT id)=2
        AND min(kind)='Concept' AND max(kind)='Concept'
        FROM member JOIN entry USING(id) WHERE name='technology')),
    ('bounded reverse step', (SELECT count(*)=2 FROM member WHERE name='return')),
    ('step order matters', (SELECT count(*)=2 FROM member WHERE name='filter_first')
        AND NOT EXISTS (SELECT 1 FROM member WHERE name='follow_first')),
    ('removal changes membership only', (SELECT count(*)=1 AND min(id)='factorial-energy'
        FROM member WHERE name='later') AND EXISTS (SELECT 1 FROM visible WHERE id='quantumscape'));

-- Compare LISFS section 2.2 with TuskDB using just the develops field at c53.
-- Without a taxonomy, each narrowing value covers its matching partners.
CREATE TEMP VIEW lisfs_listing AS
    SELECT 'develops='||value||'/' AS child FROM choices
    WHERE name='cd_partners' AND field='outgoing.develops' AND narrows
    UNION ALL
    SELECT m.id||'.md' FROM member m WHERE m.name='cd_partners' AND NOT EXISTS (
        SELECT 1 FROM available a JOIN choices c USING(name,field,value)
        WHERE a.name=m.name AND a.id=m.id AND a.field='outgoing.develops' AND c.narrows
    );
.print 'LISFS refinements and uncovered files for develops at c53'
SELECT child FROM lisfs_listing ORDER BY child;
INSERT INTO checked VALUES
    ('only LFP narrows and QuantumScape is uncovered', (SELECT count(*)=2
        AND min(child)='develops=lfp-battery/' AND max(child)='quantumscape.md' FROM lisfs_listing)),
    ('ordinary partner listing keeps both files', (SELECT count(*)=2
        AND min(child)='factorial-energy.md' AND max(child)='quantumscape.md'
        FROM listing WHERE name='cd_partners'));
UPDATE entry SET readable=0 WHERE id='lfp-battery';
INSERT INTO checked VALUES
    ('hidden LFP leaves both partners uncovered', (SELECT count(*)=2
        AND min(child)='factorial-energy.md' AND max(child)='quantumscape.md' FROM lisfs_listing)),
    ('shared technology stays discoverable without a refinement', (SELECT count(*)=1
        AND min(value)='solid-state-battery' AND min(n)=2 AND NOT max(narrows)
        FROM choices WHERE name='cd_partners' AND field='outgoing.develops'));
UPDATE entry SET readable=1 WHERE id='lfp-battery';

-- The child and all parents are ordinary entities. Store the child body once.
CREATE TEMP TABLE page (id TEXT PRIMARY KEY, version INTEGER, body TEXT);
INSERT INTO page VALUES ('quantumscape',1,'Old text');
INSERT INTO request VALUES ('children',53,'[["outgoing.parent_of",null]]');
WITH RECURSIVE numbers(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM numbers WHERE i<100)
INSERT INTO entry(id,kind) SELECT 'parent-'||i,'Entity' FROM numbers;
INSERT INTO edge(src,verb,dst) SELECT id,'parent_of','quantumscape' FROM entry WHERE id LIKE 'parent-%';
INSERT INTO request SELECT id,53,json_array(json_array('incoming.parent_of',id))
    FROM entry WHERE id LIKE 'parent-%';
INSERT INTO checked VALUES
    ('100 parents count once each', (SELECT n=100 FROM choices WHERE name='root'
        AND field='outgoing.parent_of' AND value='quantumscape')),
    ('100 parent lookups resolve one child', (SELECT count(DISTINCT name)=100
        AND count(DISTINCT id)=1 AND min(id)='quantumscape' FROM member WHERE name LIKE 'parent-%')),
    ('one child before paging', (SELECT count(*)=1 AND min(id)='quantumscape'
        FROM member WHERE name='children'));
UPDATE page SET body='New text', version=version+1 WHERE id IN
    (SELECT id FROM member WHERE name='cd_batteries');
INSERT INTO checked VALUES
    ('same edit visible through both topics and all parents', (SELECT count(*)=103
        AND count(DISTINCT id)=1 AND min(version)=2 AND min(body)='New text'
        FROM page JOIN member USING(id) WHERE name IN ('cd_batteries','cd_transport','children')
        OR name LIKE 'parent-%'));
DELETE FROM edge WHERE src='parent-1';
UPDATE entry SET readable=0 WHERE id='parent-2';
INSERT INTO checked VALUES
    ('one link removed and one parent hidden', (SELECT n=98 FROM choices WHERE name='root'
        AND field='outgoing.parent_of' AND value='quantumscape')),
    ('only two paths disappeared', (SELECT count(*)=98 FROM member WHERE name LIKE 'parent-%')
        AND NOT EXISTS (SELECT 1 FROM member WHERE name IN ('parent-1','parent-2'))),
    ('child survives with same version', (SELECT count(*)=1 AND min(version)=2
        FROM page JOIN member USING(id) WHERE name='children'));
DELETE FROM edge WHERE verb='parent_of';
DELETE FROM entry WHERE id LIKE 'parent-%';
DELETE FROM request WHERE name LIKE 'parent-%' OR name='children';
INSERT INTO checked VALUES
    ('last parent link can disappear without deleting the entry', (SELECT count(*)=1
        AND min(version)=2 FROM page JOIN member USING(id) WHERE name='root'));

-- A third partner outside energy makes forgetting an earlier filter observable.
SAVEPOINT outsider;
INSERT INTO entry (id,kind,domain) VALUES
    ('other-partner','Entity','materials'), ('other-technology','Concept','materials');
INSERT INTO edge (src,verb,dst) VALUES
    ('other-partner','works_with','northwind-energy'),
    ('other-partner','develops','other-technology');
INSERT INTO checked VALUES
    ('earlier scope survives explicit filtering', (SELECT count(*)=3 FROM member WHERE name='partners')
        AND (SELECT count(*)=2 FROM member WHERE name='inside')),
    ('earlier scope survives traversal', EXISTS (
        SELECT 1 FROM member WHERE name='technology' AND id='other-technology')
        AND NOT EXISTS (SELECT 1 FROM member WHERE name='inside_tech' AND id='other-technology'));
DELETE FROM edge WHERE src='other-partner';
DELETE FROM entry WHERE domain='materials';
RELEASE outsider;

UPDATE entry SET readable=0 WHERE id='factorial-energy';
INSERT INTO checked VALUES
    ('hidden relation does not fall back to the scalar', NOT EXISTS (SELECT 1 FROM member
        WHERE name='cd_lfp') AND EXISTS (SELECT 1 FROM member WHERE name='cd_property')),
    ('hidden developer removes the condition and target', (SELECT count(*)=2 FROM field_listing
        WHERE name='cd_partners' AND field='outgoing.develops'
        AND child IN ('develops','develops=solid-state-battery'))
        AND NOT EXISTS (SELECT 1 FROM field_listing WHERE name='cd_partners'
        AND child='develops=lfp-battery') AND NOT EXISTS (SELECT 1 FROM member
        WHERE name='cd_tech' AND id='lfp-battery')),
    ('historical discovery uses current visibility', (SELECT count(*)=1 AND min(n)=1
        AND min(value)='solid-state-battery' FROM choices
        WHERE name='partners' AND field='outgoing.develops')),
    ('hidden starting point contributes no target', (SELECT count(*)=1
        AND min(id)='solid-state-battery' FROM member WHERE name='technology'));
UPDATE entry SET readable=0 WHERE id='batteries';
INSERT INTO checked VALUES
    ('hidden parent breaks conjunction only', NOT EXISTS (SELECT 1 FROM member
        WHERE name IN ('cd_both','cd_both_reverse')) AND EXISTS (SELECT 1 FROM member
        WHERE name='cd_transport' AND id='quantumscape')),
    ('unknown and hidden topic both empty', NOT EXISTS (
        SELECT 1 FROM member WHERE name IN ('unknown','batteries'))),
    ('no hidden topic name', NOT EXISTS (
        SELECT 1 FROM listing WHERE name='energy' AND child='batteries/')),
    ('visible concept remains reachable', EXISTS (
        SELECT 1 FROM listing WHERE name='energy' AND child='lfp-battery.md'));

-- Counterexample to treating every filter as an independent entry-ID set.
CREATE TEMP TABLE citation (entry TEXT, source TEXT, status TEXT);
INSERT INTO citation VALUES ('notes','A','exact'), ('notes','B','fuzzy');
INSERT INTO checked VALUES
    ('independent filters give a false match', EXISTS (
        SELECT entry FROM citation WHERE source='A'
        INTERSECT SELECT entry FROM citation WHERE status='fuzzy')),
    ('same citation gives the right answer', NOT EXISTS (
        SELECT 1 FROM citation WHERE source='A' AND status='fuzzy'));
-- missing_embedding is evaluated at the request snapshot, even after a replacement.
-- Fix tenant, space and target kind for this fixture. Vectors stand in for float32 bytes.
CREATE TEMP TABLE embedding (
    entry_id TEXT, block_id TEXT, text_hash TEXT, seq INTEGER, vector BLOB,
    PRIMARY KEY (entry_id, block_id, text_hash, seq)
);
INSERT INTO embedding VALUES ('roadmap','b7','h1',43,X'0000803F'),
                             ('roadmap','b7','h1',44,X'00000040');
CREATE TEMP VIEW vector_at AS
    WITH versions(at_seq, hash) AS (VALUES (42,'h1'), (43,'h1'), (44,'h1'), (45,'h2'))
    SELECT at_seq, (SELECT vector FROM embedding
                    WHERE entry_id='roadmap' AND block_id='b7' AND text_hash=hash AND seq<=at_seq
                    ORDER BY seq DESC LIMIT 1) AS vector FROM versions;
INSERT INTO checked VALUES
    ('replacement retains previous vector', (SELECT vector=X'0000803F' FROM vector_at WHERE at_seq=43)),
    ('newest matching vector wins', (SELECT vector=X'00000040' FROM vector_at WHERE at_seq=44)),
    ('missing before upload and after edit', (SELECT count(*)=2 FROM vector_at WHERE vector IS NULL));

SELECT count(*) AS checks_passed FROM checked;
