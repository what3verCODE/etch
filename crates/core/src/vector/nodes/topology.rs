use super::{Contour, NodeId, Nodes};

#[derive(Clone, Copy)]
enum Cut {
    Nodes,
    Segments,
}

impl Contour {
    fn reverse(&mut self) {
        self.nodes.reverse();
        for node in &mut self.nodes {
            std::mem::swap(&mut node.incoming, &mut node.outgoing);
        }
    }

    fn close(&mut self) {
        self.closed = true;
        if self.nodes.len() > 2
            && let Some(last) = self.nodes.last().copied()
            && last.point == self.nodes[0].point
        {
            self.nodes[0].incoming = last.incoming;
            self.nodes.pop();
        }
    }

    fn finish_piece(&mut self, result: &mut Vec<Self>) {
        if let Some(last) = self.nodes.last_mut() {
            last.outgoing = None;
            result.push(std::mem::take(self));
        }
    }

    fn separate(&self, cuts: &[NodeId], cut: Cut, result: &mut Vec<Self>) {
        if cuts.is_empty() || self.nodes.len() < 2 {
            result.push(self.clone());
            return;
        }
        let count = self.nodes.len();
        let mut selected = vec![false; count];
        for &[_, index] in cuts {
            selected[index] = true;
        }
        // Start a closed contour at an actual cut, so its original closing
        // curve stays in the same piece as the first edge when both survive.
        let start = if self.closed { cuts[0][1] } else { 0 };
        let edges = if self.closed { count } else { count - 1 };
        let mut piece = Self::default();
        for offset in 0..edges {
            let index = (start + offset) % count;
            let next = (index + 1) % count;
            if selected[index] {
                piece.finish_piece(result);
                if matches!(cut, Cut::Segments) || selected[next] {
                    continue;
                }
            }
            if piece.nodes.is_empty() {
                let mut first = self.nodes[index];
                first.incoming = None;
                piece.nodes.push(first);
            }
            piece.nodes.push(self.nodes[next]);
        }
        piece.finish_piece(result);
    }
}

impl Nodes {
    pub(super) fn separate(&mut self, selected: &[NodeId]) -> Result<(), String> {
        self.cut(selected, Cut::Nodes)
    }

    /// Разрывает контуры только по выбранным рёбрам, оставляя участки между ними целыми.
    ///
    /// # Errors
    /// Отказывает при неизвестном ребре или попытке удалить последний участок пути.
    pub fn remove_segments(&mut self, mut starts: Vec<NodeId>) -> Result<(), String> {
        if starts.iter().any(|&[part, index]| {
            self.0
                .get(part)
                .and_then(|contour| contour.segment(index))
                .is_none()
        }) {
            return Err("select existing path segments".into());
        }
        starts.sort_unstable();
        starts.dedup();
        self.cut(&starts, Cut::Segments)
    }

    fn cut(&mut self, mut selected: &[NodeId], cut: Cut) -> Result<(), String> {
        let mut result = Vec::new();
        for (index, contour) in self.0.iter().enumerate() {
            let end = selected.partition_point(|id| id[0] == index);
            let (cuts, remaining) = selected.split_at(end);
            contour.separate(cuts, cut, &mut result);
            selected = remaining;
        }
        if !result.iter().any(|contour| contour.nodes.len() > 1) {
            return Err("a path needs at least one segment".into());
        }
        if result == self.0 {
            return Err("select an interior node or both ends of a segment".into());
        }
        self.0 = result;
        Ok(())
    }

    pub(super) fn join(&mut self, mut ends: [NodeId; 2]) -> Result<(), String> {
        if ends[0] == ends[1] {
            return Err("select two different path endpoints".into());
        }
        for [part, index] in ends {
            let contour = self.0.get(part).ok_or("missing contour")?;
            if contour.closed
                || contour.nodes.len() < 2
                || (index != 0 && index != contour.nodes.len() - 1)
            {
                return Err("select the ends of open contours".into());
            }
        }
        ends.sort_unstable();
        let [[left, start], [right, end]] = ends;
        if left == right {
            self.0[left].close();
            return Ok(());
        }
        let mut tail = self.0.remove(right);
        let head = &mut self.0[left];
        if start == 0 {
            head.reverse();
        }
        if end != 0 {
            tail.reverse();
        }
        let anchor = head.nodes.last_mut().ok_or("empty contour")?;
        let next = &mut tail.nodes[0];
        if anchor.point == next.point {
            anchor.outgoing = next.outgoing;
            head.nodes.extend_from_slice(&tail.nodes[1..]);
        } else {
            anchor.outgoing = None;
            next.incoming = None;
            head.nodes.append(&mut tail.nodes);
        }
        Ok(())
    }
}
